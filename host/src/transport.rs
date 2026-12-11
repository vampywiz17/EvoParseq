//! Standard ICE/DTLS below the independent EvoParseq application protocol.
//! No RTP, SCTP, Parsec/Phaze session runtime or second GUI is linked.
use crate::diagnostics::step;
use crate::{negotiation::Hello, route::Attempt, signaling::Description};
use anyhow::{anyhow, ensure, Result};
use dtls::{
    config::{ClientAuthType, Config, ExtendedMasterSecretType},
    conn::DTLSConn,
    crypto::Certificate,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot};
use webrtc_ice::{
    agent::{agent_config::AgentConfig, Agent},
    candidate::{candidate_base::unmarshal_candidate, CandidateType},
    network_type::NetworkType,
    url::Url,
};
use zeroize::ZeroizeOnDrop;

#[derive(Clone, Serialize, Deserialize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    pub username: String,
    pub password: String,
    pub expires: u64,
}
impl Turn {
    pub fn validate(&self, now: u64) -> Result<()> {
        ensure!(
            !self.username.is_empty()
                && self.username.len() <= 1024
                && !self.password.is_empty()
                && self.password.len() <= 1024,
            "invalid TURN credentials"
        );
        ensure!(
            self.expires > now.saturating_add(60) && self.expires <= now.saturating_add(86400),
            "TURN credentials expire too soon or exceed the host limit"
        );
        Ok(())
    }
    pub fn from_environment() -> Result<Self> {
        let credentials = Self {
            username: std::env::var("EVOPARSEQ_CF_TURN_USERNAME")?,
            password: std::env::var("EVOPARSEQ_CF_TURN_PASSWORD")?,
            expires: std::env::var("EVOPARSEQ_CF_TURN_EXPIRES")?.parse()?,
        };
        credentials.validate(crate::signaling::unix_seconds()?)?;
        Ok(credentials)
    }
}
pub struct Endpoint {
    pub agent: Agent,
    certificate: Certificate,
}
#[derive(Debug)]
pub struct Unreachable;
impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ICE could not establish this route")
    }
}
impl std::error::Error for Unreachable {}
impl Endpoint {
    pub async fn new(attempt: Attempt, turn: Option<&Turn>, loopback: bool) -> Result<Self> {
        let mut urls = Vec::new();
        let candidate_types = if attempt == Attempt::Direct {
            if !loopback {
                urls.push(Url::parse_url("stun:stun.cloudflare.com:3478")?);
            }
            vec![
                CandidateType::Host,
                CandidateType::ServerReflexive,
                CandidateType::PeerReflexive,
            ]
        } else {
            let turn = turn.ok_or_else(|| {
                anyhow!("Cloudflare TURN short-lived credentials are not configured")
            })?;
            turn.validate(crate::signaling::unix_seconds()?)?;
            let address = match attempt {
                Attempt::TurnUdp => "turn:turn.cloudflare.com:3478?transport=udp",
                Attempt::TurnTcp => "turn:turn.cloudflare.com:3478?transport=tcp",
                Attempt::TurnTls => "turns:turn.cloudflare.com:443?transport=tcp",
                _ => unreachable!(),
            };
            let mut url = Url::parse_url(address)?;
            url.username = turn.username.clone();
            url.password = turn.password.clone();
            urls.push(url);
            vec![CandidateType::Relay]
        };
        let agent = Agent::new(AgentConfig {
            urls,
            candidate_types,
            network_types: vec![NetworkType::Udp4, NetworkType::Udp6],
            include_loopback: loopback,
            ..Default::default()
        })
        .await?;
        let certificate = Certificate::generate_self_signed(vec!["evoparseq.invalid".into()])?;
        Ok(Self { agent, certificate })
    }
    pub async fn description(&self) -> Result<Description> {
        let (done, wait) = oneshot::channel();
        let mut done = Some(done);
        self.agent.on_candidate(Box::new(move |candidate| {
            if candidate.is_none() {
                if let Some(done) = done.take() {
                    let _ = done.send(());
                }
            }
            Box::pin(async {})
        }));
        self.agent.gather_candidates()?;
        step("ice_gather", async {
            tokio::time::timeout(Duration::from_secs(10), wait)
                .await
                .map_err(|_| Unreachable)??;
            Ok(())
        })
        .await?;
        let gathered = self.agent.get_local_candidates().await?;
        log::info!(target:crate::diagnostics::TARGET,"local_candidates={} host={} server_reflexive={} relay={}",gathered.len(),gathered.iter().filter(|c|c.candidate_type()==CandidateType::Host).count(),gathered.iter().filter(|c|c.candidate_type()==CandidateType::ServerReflexive).count(),gathered.iter().filter(|c|c.candidate_type()==CandidateType::Relay).count());
        let candidates = gathered.iter().map(|c| c.marshal()).collect();
        let (ufrag, password) = self.agent.get_local_user_credentials().await;
        let description = Description {
            ufrag,
            password,
            candidates,
            fingerprint: Sha256::digest(self.certificate.certificate[0].as_ref()).to_vec(),
            hello: Hello::implemented().encode()?,
        };
        description.validate()?;
        Ok(description)
    }
    pub async fn establish(&self, remote: &Description, client: bool) -> Result<DTLSConn> {
        remote.validate()?;
        Hello::implemented().negotiate(&Hello::decode(&remote.hello)?, crate::negotiation::H264)?;
        for candidate in &remote.candidates {
            let candidate: Arc<dyn webrtc_ice::candidate::Candidate + Send + Sync> =
                Arc::new(unmarshal_candidate(candidate)?);
            self.agent.add_remote_candidate(&candidate)?;
        }
        let (_cancel, rx) = mpsc::channel(1);
        log::info!(target:crate::diagnostics::TARGET,"remote_candidates={}",remote.candidates.len());
        let raw: Arc<dyn webrtc_util::Conn + Send + Sync> = step("ice_connect", async {
            let raw: Arc<dyn webrtc_util::Conn + Send + Sync> = if client {
                tokio::time::timeout(
                    Duration::from_secs(8),
                    self.agent
                        .dial(rx, remote.ufrag.clone(), remote.password.clone()),
                )
                .await
                .map_err(|_| Unreachable)??
            } else {
                tokio::time::timeout(
                    Duration::from_secs(8),
                    self.agent
                        .accept(rx, remote.ufrag.clone(), remote.password.clone()),
                )
                .await
                .map_err(|_| Unreachable)??
            };
            Ok(raw)
        })
        .await?;
        ensure!(
            self.agent.get_selected_candidate_pair().is_some(),
            "ICE completed without selected-pair evidence"
        );
        let fingerprint = remote.fingerprint.clone();
        let verify = Arc::new(
            move |certificates: &[Vec<u8>], _: &[rustls::pki_types::CertificateDer<'static>]| {
                if certificates
                    .first()
                    .is_some_and(|cert| Sha256::digest(cert).as_slice() == fingerprint.as_slice())
                {
                    Ok(())
                } else {
                    Err(dtls::Error::Other(
                        "authenticated Nostr certificate pin mismatch".into(),
                    ))
                }
            },
        );
        let config = Config {
            certificates: vec![self.certificate.clone()],
            client_auth: ClientAuthType::RequireAnyClientCert,
            extended_master_secret: ExtendedMasterSecretType::Require,
            // Self-signed endpoint certificates use the mandatory authenticated
            // fingerprint callback instead of a public-CA hostname contract.
            insecure_skip_verify: true,
            verify_peer_certificate: Some(verify),
            mtu: 1200,
            ..Default::default()
        };
        step("dtls_handshake", async {
            Ok(tokio::time::timeout(
                Duration::from_secs(8),
                DTLSConn::new(raw, config, client, None),
            )
            .await??)
        })
        .await
    }
    pub fn selected_route(&self) -> Option<&'static str> {
        self.agent.get_selected_candidate_pair().map(|pair| {
            if pair.local.candidate_type() == CandidateType::Relay
                || pair.remote.candidate_type() == CandidateType::Relay
            {
                "TURN"
            } else {
                "Direct"
            }
        })
    }
    pub async fn close(&self) {
        let _ = self.agent.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn independent_protocol_uses_real_ice_dtls_loopback() {
        let a = Endpoint::new(Attempt::Direct, None, true).await.unwrap();
        let b = Endpoint::new(Attempt::Direct, None, true).await.unwrap();
        let (ad, bd) = tokio::join!(a.description(), b.description());
        let ad = ad.unwrap();
        let bd = bd.unwrap();
        let (ac, bc) = tokio::join!(a.establish(&bd, true), b.establish(&ad, false));
        let ac = ac.unwrap();
        let bc = bc.unwrap();
        ac.write(b"EVPQ offline fixture", Some(Duration::from_secs(2)))
            .await
            .unwrap();
        let mut bytes = [0u8; 100];
        let n = bc
            .read(&mut bytes, Some(Duration::from_secs(2)))
            .await
            .unwrap();
        assert_eq!(&bytes[..n], b"EVPQ offline fixture");
        assert_eq!(a.selected_route(), Some("Direct"));
        let _ = ac.close().await;
        let _ = bc.close().await;
        a.close().await;
        b.close().await;
    }
    #[test]
    fn turn_secrets_are_bounded_and_short_lived() {
        let t = Turn {
            username: "synthetic".into(),
            password: crate::signaling::session_id().unwrap(),
            expires: 3600,
        };
        assert!(t.validate(0).is_ok());
        assert!(t.validate(3540).is_err());
        assert!(t.validate(3600).is_err());
        let mut bad = t.clone();
        bad.expires = 86401;
        assert!(bad.validate(0).is_err());
        let mut bad = t.clone();
        bad.username.clear();
        assert!(bad.validate(0).is_err());
        let mut bad = t.clone();
        bad.password.clear();
        assert!(bad.validate(0).is_err());
        let mut bad = t.clone();
        bad.password = "x".repeat(1025);
        assert!(bad.validate(0).is_err());
    }
    #[tokio::test]
    async fn mismatched_authenticated_fingerprint_fails_without_route_retry_classification() {
        let a = Endpoint::new(Attempt::Direct, None, true).await.unwrap();
        let b = Endpoint::new(Attempt::Direct, None, true).await.unwrap();
        let (ad, bd) = tokio::join!(a.description(), b.description());
        let ad = ad.unwrap();
        let mut bd = bd.unwrap();
        bd.fingerprint[0] ^= 1;
        let (ac, bc) = tokio::join!(a.establish(&bd, true), b.establish(&ad, false));
        assert!(ac.is_err());
        assert!(!ac.err().unwrap().is::<Unreachable>());
        if let Ok(connection) = bc {
            let _ = connection.close().await;
        }
        a.close().await;
        b.close().await;
    }
}
