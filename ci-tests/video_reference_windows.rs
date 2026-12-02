//! Offline native adapter only. Uses the real application's VideoProcessorBlt
//! and captures its backbuffer before Present; no live pixel access is added.
use super::*;
use crate::video_reference::{Case, Comparison};
use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER, WINDOW_EX_STYLE,
    WS_POPUP,
};

struct TestWindow(HWND);
impl Drop for TestWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

pub(super) unsafe fn capture(
    renderer: &Renderer,
    back: &ID3D11Texture2D,
    size: (u32, u32),
    case: Case,
) -> Result<Comparison> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    back.GetDesc(&mut desc);
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    desc.MiscFlags = 0;
    let mut staging = None;
    api(
        "reference-staging",
        renderer
            .device
            .CreateTexture2D(&desc, None, Some(&mut staging)),
    )?;
    let staging = staging.ok_or_else(|| unavailable("reference-null-staging"))?;
    let context = renderer
        .device
        .GetImmediateContext()
        .map_err(|_| unavailable("reference-context"))?;
    context.CopyResource(&staging, back);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    api(
        "reference-map",
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)),
    )?;
    let result = if mapped.pData.is_null() || size != (case.width, case.height) {
        Err(unavailable("reference-capture-geometry"))
    } else {
        // SAFETY: mapped staging storage has RowPitch bytes for each output row.
        let bytes = std::slice::from_raw_parts(
            mapped.pData.cast::<u8>(),
            mapped.RowPitch as usize * size.1 as usize,
        );
        (if desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM {
            case.rgb10(bytes, mapped.RowPitch as usize)
        } else {
            case.rgba8(bytes, mapped.RowPitch as usize, true)
        })
        .map_err(|_| unavailable("reference-capture-layout"))
    };
    context.Unmap(&staging, 0);
    result
}

#[test]
fn native_video_processor_uses_the_shared_moving_reference_and_precision_report() {
    unsafe {
        let _runtime = Runtime::start().expect("offline COM/MF runtime");
        let (device, context) = match create_device(None) {
            Ok(device) => device,
            Err(error) if error.hresult.as_deref() == Some("0x887A0004") => {
                eprintln!("UNSUPPORTED: no D3D11 hardware video device on this CI machine");
                return;
            }
            Err(error) => panic!("D3D11 setup failed: {error:?}"),
        };
        let video: ID3D11VideoDevice = match device.cast() {
            Ok(video) => video,
            Err(error) if error.code() == windows::core::HRESULT(0x80004002u32 as i32) => {
                eprintln!("UNSUPPORTED: no D3D11 video interface");
                return;
            }
            Err(error) => panic!("video interface failed: {error:?}"),
        };
        for full in [false, true] {
            for ten in [false, true] {
                for range in [false, true] {
                    let mut first = Case::moving(0, full, ten, range);
                    first.width = 64;
                    first.height = 32;
                    let format = match (full, ten) {
                        (false, false) => DXGI_FORMAT_NV12,
                        (false, true) => DXGI_FORMAT_P010,
                        (true, false) => DXGI_FORMAT_AYUV,
                        (true, true) => DXGI_FORMAT_Y410,
                    };
                    let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                        InputFrameRate: DXGI_RATIONAL {
                            Numerator: 60,
                            Denominator: 1,
                        },
                        OutputFrameRate: DXGI_RATIONAL {
                            Numerator: 60,
                            Denominator: 1,
                        },
                        InputWidth: first.width,
                        InputHeight: first.height,
                        OutputWidth: first.width,
                        OutputHeight: first.height,
                        Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                    };
                    let enumeration = video
                        .CreateVideoProcessorEnumerator(&desc)
                        .expect("reference enumerator");
                    let caps = enumeration
                        .CheckVideoProcessorFormat(format)
                        .expect("input format capability query");
                    let color = crate::video_color::processor_color(
                        Some(1),
                        Some(if range { 1 } else { 2 }),
                    );
                    if caps & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0
                        || (full && ten && !supports_rgb10(&device, &enumeration, color, format))
                    {
                        eprintln!("UNSUPPORTED reference input {format:?}, full range={range}");
                        continue;
                    }
                    let hwnd = CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        w!("STATIC"),
                        w!("Offline video reference"),
                        WS_POPUP,
                        0,
                        0,
                        first.width as i32,
                        first.height as i32,
                        None,
                        None,
                        None,
                        None,
                    )
                    .expect("reference window");
                    let _window = TestWindow(hwnd);
                    let mut renderer = Renderer::create_on_device(
                        hwnd,
                        device.clone(),
                        context.clone(),
                        PresentationMode::Automatic,
                    )
                    .expect("reference renderer");
                    let shared = Arc::new((Mutex::new(Queue::default()), Condvar::new(), None));
                    let mut cases: Vec<_> = (0..3)
                        .map(|frame| {
                            let mut case = first;
                            case.frame = frame;
                            case
                        })
                        .collect();
                    if ten {
                        cases.push(Case::ramp(full, range));
                    }
                    for case in cases {
                        SetWindowPos(
                            hwnd,
                            None,
                            0,
                            0,
                            case.width as i32,
                            case.height as i32,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        )
                        .expect("reference output geometry");
                        let (bytes, pitch) = case.dxgi();
                        let desc = D3D11_TEXTURE2D_DESC {
                            Width: case.width,
                            Height: case.height,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: format,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_DEFAULT,
                            BindFlags: D3D11_BIND_DECODER.0 as u32,
                            ..Default::default()
                        };
                        let data = D3D11_SUBRESOURCE_DATA {
                            pSysMem: bytes.as_ptr().cast(),
                            SysMemPitch: pitch,
                            SysMemSlicePitch: 0,
                        };
                        let mut input = None;
                        device
                            .CreateTexture2D(&desc, Some(&data), Some(&mut input))
                            .expect("declared reference input format");
                        renderer.reference_case = Some(case);
                        renderer.reference_result = None;
                        renderer
                            .present_frame(
                                &input.unwrap(),
                                0,
                                RECT {
                                    left: 0,
                                    top: 0,
                                    right: case.width as i32,
                                    bottom: case.height as i32,
                                },
                                color,
                                &shared,
                            )
                            .expect("production reference conversion");
                        let report = renderer
                            .reference_result
                            .take()
                            .expect("pre-Present capture");
                        assert_eq!(report.mismatches, 0, "{case:?}: {report:?}");
                        if case.width == 1024 {
                            if report.capture_bits == 10 {
                                assert!(
                                    report.distinct_red > 256,
                                    "10-bit ramp collapsed: {report:?}"
                                );
                            } else {
                                eprintln!(
                                    "UNSUPPORTED precision: this output capture is only 8-bit"
                                );
                            }
                        }
                        eprintln!("reference {case:?}: {report:?}");
                    }
                }
            }
        }
    }
}

pub(super) unsafe fn capture_clip(
    renderer: &Renderer,
    back: &ID3D11Texture2D,
    size: (u32, u32),
    clip: crate::video_clips::Clip,
    frame: usize,
) -> Result<Comparison> {
    if size != (clip.width, clip.height) {
        return Err(unavailable("clip-capture-geometry"));
    }
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    back.GetDesc(&mut desc);
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.MiscFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut staging = None;
    api(
        "clip-staging",
        renderer
            .device
            .CreateTexture2D(&desc, None, Some(&mut staging)),
    )?;
    let staging = staging.ok_or_else(|| unavailable("clip-null-staging"))?;
    let context = api("clip-context", renderer.device.GetImmediateContext())?;
    context.CopyResource(&staging, back);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    api(
        "clip-map",
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)),
    )?;
    let result = if mapped.pData.is_null() || mapped.RowPitch < size.0 * 4 {
        Err(unavailable("clip-row-pitch"))
    } else {
        let bytes = std::slice::from_raw_parts(
            mapped.pData.cast::<u8>(),
            mapped.RowPitch as usize * size.1 as usize,
        );
        clip.check(frame, |x, y| {
            let p = bytes
                .get(y * mapped.RowPitch as usize + x * 4..)?
                .get(..4)?;
            if desc.Format == DXGI_FORMAT_R10G10B10A2_UNORM {
                let p = u32::from_le_bytes(p.try_into().ok()?);
                Some([
                    (((p & 1023) * 255 + 511) / 1023) as u8,
                    ((((p >> 10) & 1023) * 255 + 511) / 1023) as u8,
                    ((((p >> 20) & 1023) * 255 + 511) / 1023) as u8,
                    255,
                ])
            } else {
                Some([p[2], p[1], p[0], p[3]])
            }
        })
        .map_err(|_| unavailable("clip-reference-layout"))
    };
    context.Unmap(&staging, 0);
    result
}

#[test]
#[cfg(feature = "vendor-video")]
fn native_direct_decoder_matches_the_shared_compressed_pixel_references() {
    unsafe {
        let _runtime = Runtime::start().expect("offline runtime");
        let (device, _context) = match create_device(None) {
            Ok(value) => value,
            Err(error) if error.hresult.as_deref() == Some("0x887A0004") => {
                eprintln!("UNSUPPORTED: no D3D11 hardware decoder");
                return;
            }
            Err(error) => panic!("decoder device failed: {error:?}"),
        };
        let desc = device
            .cast::<IDXGIDevice>()
            .unwrap()
            .GetAdapter()
            .unwrap()
            .GetDesc()
            .unwrap();
        let luid =
            ((desc.AdapterLuid.HighPart as u32 as u64) << 32) | u64::from(desc.AdapterLuid.LowPart);
        for clip in crate::video_clips::CLIPS {
            let supported = if clip.full_chroma {
                hevc_444_available(None, clip.ten_bit)
            } else if clip.ten_bit {
                hevc_ten_bit_available(None)
            } else {
                hevc_available(None)
            };
            if !supported {
                eprintln!("UNSUPPORTED decoded reference {}", clip.name);
                continue;
            }
            let mut decoder = evoparseq_video::Decoder::open(
                evoparseq_video::Mode::DirectD3d11,
                luid,
                (clip.width, clip.height),
                (clip.width, clip.height),
                if clip.ten_bit { 10 } else { 8 },
            )
            .expect("declared decoder");
            let native = decoder.native_device().unwrap();
            let context = native.GetImmediateContext().unwrap();
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Offline decoder reference"),
                WS_POPUP,
                0,
                0,
                clip.width as i32,
                clip.height as i32,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _window = TestWindow(hwnd);
            let mut renderer =
                Renderer::create_on_device(hwnd, native, context, PresentationMode::Automatic)
                    .expect("decoder renderer");
            let shared = Arc::new((Mutex::new(Queue::default()), Condvar::new(), None));
            let mut outputs = 0;
            for (frame, unit) in clip.units().unwrap().into_iter().enumerate() {
                decoder
                    .feed(unit, |picture| {
                        renderer.reference_clip = Some((clip, frame));
                        renderer.reference_result = None;
                        renderer
                            .present_frame(
                                picture.texture,
                                picture.slice,
                                RECT {
                                    left: picture.layout.left as i32,
                                    top: picture.layout.top as i32,
                                    right: (picture.layout.left + picture.layout.width) as i32,
                                    bottom: (picture.layout.top + picture.layout.height) as i32,
                                },
                                crate::video_color::processor_color(Some(1), Some(2)),
                                &shared,
                            )
                            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                        let report = renderer
                            .reference_result
                            .take()
                            .expect("decoded pixel capture");
                        assert_eq!(
                            report.mismatches, 0,
                            "{} frame {frame}: {report:?}",
                            clip.name
                        );
                        outputs += 1;
                        Ok(())
                    })
                    .expect("actual decoded reference");
            }
            assert_eq!(
                outputs, 3,
                "{} must actually decode all three pictures",
                clip.name
            );
        }
    }
}
