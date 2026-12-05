//! Vulkan mappings for the shared sample layout. Both transports use this adapter.
use crate::video_format::Format;
use ash::vk;

pub fn pixel(f: Format) -> vk::Format {
    match (f.full_chroma, f.ten_bit) {
        (false, false) => vk::Format::G8_B8R8_2PLANE_420_UNORM,
        (false, true) => vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
        (true, false) => vk::Format::G8_B8_R8_3PLANE_444_UNORM,
        (true, true) => vk::Format::G10X6_B10X6_R10X6_3PLANE_444_UNORM_3PACK16,
    }
}
pub fn chroma(f: Format) -> vk::VideoChromaSubsamplingFlagsKHR {
    if f.full_chroma {
        vk::VideoChromaSubsamplingFlagsKHR::TYPE_444
    } else {
        vk::VideoChromaSubsamplingFlagsKHR::TYPE_420
    }
}
pub fn depth(f: Format) -> vk::VideoComponentBitDepthFlagsKHR {
    if f.ten_bit {
        vk::VideoComponentBitDepthFlagsKHR::TYPE_10
    } else {
        vk::VideoComponentBitDepthFlagsKHR::TYPE_8
    }
}
pub fn from_profile(profile: &vk::VideoProfileInfoKHR<'_>) -> Format {
    Format {
        full_chroma: profile.chroma_subsampling == vk::VideoChromaSubsamplingFlagsKHR::TYPE_444,
        ten_bit: profile.luma_bit_depth == vk::VideoComponentBitDepthFlagsKHR::TYPE_10,
    }
}

/// Existing shader ABI: normalized visible area/crop, then range/output/rotation
/// and the exact sample-layout bits. Coded dimensions are validated by the SPS.
pub fn presentation(
    format: Format,
    coded: (u32, u32),
    visible: (u32, u32),
    crop: [u32; 4],
    full_range: bool,
    srgb: bool,
    rotation: u8,
) -> [f32; 8] {
    [
        visible.0 as f32 / coded.0 as f32,
        visible.1 as f32 / coded.1 as f32,
        (crop[0] * format.crop_unit()) as f32 / coded.0 as f32,
        (crop[2] * format.crop_unit()) as f32 / coded.1 as f32,
        if full_range { 1.0 } else { 0.0 },
        if srgb { 1.0 } else { 0.0 },
        f32::from(rotation),
        f32::from(u8::from(format.ten_bit) | (u8::from(format.full_chroma) << 1)),
    ]
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linux_shader_settings_preserve_layout_bits_crop_range_and_orientation() {
        for full_chroma in [false, true] {
            for ten_bit in [false, true] {
                let format = Format {
                    full_chroma,
                    ten_bit,
                };
                for full_range in [false, true] {
                    for srgb in [false, true] {
                        for rotation in 0..4 {
                            let values = presentation(
                                format,
                                (128, 64),
                                (64, 32),
                                [4, 8, 2, 6],
                                full_range,
                                srgb,
                                rotation,
                            );
                            assert_eq!(&values[..2], &[0.5, 0.5]);
                            let inset = if full_chroma { 0.03125 } else { 0.0625 };
                            assert_eq!(&values[2..4], &[inset, inset]);
                            assert_eq!(
                                &values[4..7],
                                &[
                                    if full_range { 1. } else { 0. },
                                    if srgb { 1. } else { 0. },
                                    f32::from(rotation)
                                ]
                            );
                            assert_eq!(
                                values[7],
                                match (full_chroma, ten_bit) {
                                    (false, false) => 0.,
                                    (false, true) => 1.,
                                    (true, false) => 2.,
                                    (true, true) => 3.,
                                }
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn linux_video_profiles_map_exact_depth_chroma_and_original_plane_formats() {
        let expected = [
            vk::Format::G8_B8R8_2PLANE_420_UNORM,
            vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
            vk::Format::G8_B8_R8_3PLANE_444_UNORM,
            vk::Format::G10X6_B10X6_R10X6_3PLANE_444_UNORM_3PACK16,
        ];
        for (i, p) in expected.into_iter().enumerate() {
            let f = Format {
                full_chroma: i >= 2,
                ten_bit: i % 2 != 0,
            };
            assert_eq!(pixel(f), p);
            let profile = vk::VideoProfileInfoKHR::default()
                .chroma_subsampling(chroma(f))
                .luma_bit_depth(depth(f))
                .chroma_bit_depth(depth(f));
            assert_eq!(from_profile(&profile), f);
        }
    }
}
