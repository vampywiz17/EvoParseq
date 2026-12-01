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
#[cfg(test)]
mod tests {
    use super::*;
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
