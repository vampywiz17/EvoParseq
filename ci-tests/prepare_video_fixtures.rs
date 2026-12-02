//! Offline fixture maintenance: rustc this file, then pass lowlat checkout and
//! output directory. Requires FFmpeg's decoder/hevc_metadata, never an encoder.
use std::{fs, path::Path, process::Command};
const PIN: &str = "5f8db5689e55de0d396b0520824caa9fc053dd86";
fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    let source = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    fs::create_dir_all(out).unwrap();
    for (name, original) in [
        ("hevc-ipp", "hevc-ipp"),
        ("hevc-main10", "hevc-main10"),
        ("hevc-444-main10", "hevc-nvenc-444-10"),
    ] {
        let input = Command::new("git")
            .arg("-C")
            .arg(source)
            .arg("show")
            .arg(format!(
                "{PIN}:crates/decode/tests/data/fixtures/{original}.bin"
            ))
            .output()
            .unwrap();
        assert!(input.status.success());
        let mut at = 0;
        let mut annex = Vec::new();
        for _ in 0..3 {
            let size = u32::from_le_bytes(input.stdout[at..at + 4].try_into().unwrap()) as usize;
            annex.extend_from_slice(&input.stdout[at + 4..at + 4 + size]);
            at += 4 + size;
        }
        let raw = std::env::temp_dir().join(format!("evoparseq-{name}-input.hevc"));
        let tagged = std::env::temp_dir().join(format!("evoparseq-{name}-709.hevc"));
        let rgba = std::env::temp_dir().join(format!("evoparseq-{name}-709.rgba"));
        fs::write(&raw, annex).unwrap();
        let status=Command::new("ffmpeg").args(["-v","error","-y","-i"]).arg(&raw)
            .args(["-c:v","copy","-bsf:v","hevc_metadata=aud=insert:colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1:video_full_range_flag=0","-frames:v","3","-f","hevc"])
            .arg(&tagged).status().unwrap();
        assert!(status.success());
        let reference = Command::new("ffmpeg")
            .args(["-hide_banner", "-y", "-i"])
            .arg(&tagged)
            .args(["-frames:v", "3", "-pix_fmt", "rgba", "-f", "rawvideo"])
            .arg(&rgba)
            .output()
            .unwrap();
        assert!(
            reference.status.success(),
            "{}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let info = String::from_utf8_lossy(&reference.stderr);
        let (w, h) = info
            .split_whitespace()
            .find_map(|s| {
                let s = s.trim_matches(|c: char| !c.is_ascii_digit() && c != 'x');
                let (w, h) = s.split_once('x')?;
                Some((w.parse::<usize>().ok()?, h.parse::<usize>().ok()?))
            })
            .expect("decoded geometry");
        let bytes = fs::read(&tagged).unwrap();
        let mut units = Vec::new();
        let mut i = 0;
        while i + 5 < bytes.len() {
            let prefix = if bytes[i..].starts_with(&[0, 0, 0, 1]) {
                4
            } else if bytes[i..].starts_with(&[0, 0, 1]) {
                3
            } else {
                i += 1;
                continue;
            };
            if (bytes[i + prefix] >> 1) & 63 == 35 {
                units.push(i);
            }
            i += prefix;
        }
        assert_eq!(units.len(), 3, "AUD framing");
        assert_eq!(units[0], 0, "unexpected data before AUD");
        units.push(bytes.len());
        let mut framed = Vec::new();
        for pair in units.windows(2) {
            let unit = &bytes[pair[0]..pair[1]];
            framed.extend_from_slice(&(unit.len() as u32).to_le_bytes());
            framed.extend_from_slice(unit);
        }
        fs::write(out.join(format!("{name}.bin")), framed).unwrap();
        let reference = fs::read(rgba).unwrap();
        assert_eq!(reference.len(), w * h * 4 * 3);
        let mut samples = Vec::new();
        for frame in reference.chunks_exact(w * h * 4) {
            let mut selected = Vec::new();
            // Samples are selected from the independent decoder's reference,
            // away from chroma reconstruction edges. Native captures never
            // influence the reference or its fixed tolerance.
            for y in (4..h - 4).step_by(8) {
                for x in (4..w - 4).step_by(8) {
                    let center = &frame[(y * w + x) * 4..][..4];
                    let flat = (y - 2..=y + 2).all(|yy| {
                        (x - 2..=x + 2).all(|xx| {
                            frame[(yy * w + xx) * 4..][..3]
                                .iter()
                                .zip(center)
                                .all(|(a, b)| a.abs_diff(*b) <= 4)
                        })
                    });
                    if flat {
                        selected.extend_from_slice(&(x as u16).to_le_bytes());
                        selected.extend_from_slice(&(y as u16).to_le_bytes());
                        selected.extend_from_slice(center);
                    }
                }
            }
            let count = selected.len() / 8;
            assert!(count >= 16, "too few independent samples: {name}");
            samples.extend_from_slice(&(count as u16).to_le_bytes());
            samples.extend_from_slice(&selected);
        }
        fs::write(out.join(format!("{name}.samples")), samples).unwrap();
        println!("{name}: {w}x{h}, three frames, source {original} at {PIN}");
    }
}
