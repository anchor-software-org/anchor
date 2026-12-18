//! Real H.264 Annex-B NAL unit & SPS bitstream parser for E2E frame validation.
//!
//! Validates Annex-B start codes (`00 00 01` / `00 00 00 01`), extracts NAL
//! unit types (SPS=7, PPS=8, IDR=5, non-IDR=1), strips Emulation Prevention
//! Bytes (`00 00 03`), and decodes the H.264 SPS (ITU-T H.264 §7.3.2.1.1) to
//! compute the exact encoded frame `(width, height)` in pixels.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpsInfo {
    pub profile_idc: u8,
    pub level_idc: u8,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAccessUnit {
    pub nal_types: Vec<u8>,
    pub has_sps: bool,
    pub has_pps: bool,
    pub has_idr: bool,
    pub sps: Option<SpsInfo>,
}

/// Split an Annex-B H.264 access unit into raw NAL unit slices (without start codes).
pub fn split_annex_b_nals(au: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= au.len() {
        if au[i] == 0 && au[i + 1] == 0 {
            if i + 4 <= au.len() && au[i + 2] == 0 && au[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            } else if au[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            }
        }
        i += 1;
    }

    let mut nals = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let (_, payload_start) = starts[idx];
        let payload_end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            au.len()
        };
        if payload_start < payload_end {
            nals.push(&au[payload_start..payload_end]);
        }
    }
    nals
}

/// Parse an Annex-B H.264 access unit, extracting NAL unit types and SPS dimensions.
pub fn parse_access_unit(au: &[u8]) -> ParsedAccessUnit {
    let nals = split_annex_b_nals(au);
    let mut nal_types = Vec::with_capacity(nals.len());
    let mut has_sps = false;
    let mut has_pps = false;
    let mut has_idr = false;
    let mut sps = None;

    for nal in nals {
        if nal.is_empty() {
            continue;
        }
        let nal_type = nal[0] & 0x1F;
        nal_types.push(nal_type);
        match nal_type {
            5 => has_idr = true,
            7 => {
                has_sps = true;
                if sps.is_none() {
                    sps = parse_sps_nal(nal);
                }
            }
            8 => has_pps = true,
            _ => {}
        }
    }

    ParsedAccessUnit {
        nal_types,
        has_sps,
        has_pps,
        has_idr,
        sps,
    }
}

/// Strip H.264 Emulation Prevention Bytes (`0x00 0x00 0x03` -> `0x00 0x00`) to yield RBSP.
fn nal_to_rbsp(nal_body: &[u8]) -> Vec<u8> {
    let mut rbsp = Vec::with_capacity(nal_body.len());
    let mut i = 0;
    while i < nal_body.len() {
        if i + 2 < nal_body.len()
            && nal_body[i] == 0x00
            && nal_body[i + 1] == 0x00
            && nal_body[i + 2] == 0x03
        {
            rbsp.push(0x00);
            rbsp.push(0x00);
            i += 3;
        } else {
            rbsp.push(nal_body[i]);
            i += 1;
        }
    }
    rbsp
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bit(&mut self) -> Option<u32> {
        let byte_idx = self.bit_pos / 8;
        if byte_idx >= self.data.len() {
            return None;
        }
        let bit_offset = 7 - (self.bit_pos % 8);
        self.bit_pos += 1;
        Some(((self.data[byte_idx] >> bit_offset) & 1) as u32)
    }

    fn read_bits(&mut self, n: usize) -> Option<u32> {
        let mut val = 0u32;
        for _ in 0..n {
            val = (val << 1) | self.read_bit()?;
        }
        Some(val)
    }

    /// Unsigned Exp-Golomb `ue(v)`.
    fn read_ue(&mut self) -> Option<u32> {
        let mut zeros = 0usize;
        while self.read_bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let suffix = self.read_bits(zeros)?;
        Some(((1u32 << zeros) - 1).checked_add(suffix)?)
    }

    /// Signed Exp-Golomb `se(v)`.
    fn read_se(&mut self) -> Option<i32> {
        let code_num = self.read_ue()?;
        let val = ((code_num + 1) / 2) as i32;
        if code_num % 2 == 1 {
            Some(val)
        } else {
            Some(-val)
        }
    }

    fn skip_scaling_list(&mut self, size: usize) -> Option<()> {
        let mut last_scale = 8i32;
        let mut next_scale = 8i32;
        for _ in 0..size {
            if next_scale != 0 {
                let delta = self.read_se()?;
                next_scale = (last_scale + delta + 256) % 256;
            }
            last_scale = if next_scale == 0 {
                last_scale
            } else {
                next_scale
            };
        }
        Some(())
    }
}

/// Parse an H.264 SPS NAL unit (including its 1-byte NAL header) into `SpsInfo`.
pub fn parse_sps_nal(nal: &[u8]) -> Option<SpsInfo> {
    if nal.len() < 4 || (nal[0] & 0x1F) != 7 {
        return None;
    }
    let rbsp = nal_to_rbsp(&nal[1..]);
    let mut r = BitReader::new(&rbsp);

    let profile_idc = r.read_bits(8)? as u8;
    let _constraint_flags = r.read_bits(8)?;
    let level_idc = r.read_bits(8)? as u8;
    let _sps_id = r.read_ue()?;

    let mut chroma_format_idc = 1u32;
    let mut separate_colour_plane_flag = 0u32;

    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.read_ue()?;
        if chroma_format_idc == 3 {
            separate_colour_plane_flag = r.read_bit()?;
        }
        let _bit_depth_luma_minus8 = r.read_ue()?;
        let _bit_depth_chroma_minus8 = r.read_ue()?;
        let _qpprime_y_zero_transform_bypass_flag = r.read_bit()?;
        let seq_scaling_matrix_present_flag = r.read_bit()?;
        if seq_scaling_matrix_present_flag != 0 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                if r.read_bit()? != 0 {
                    let size = if i < 6 { 16 } else { 64 };
                    r.skip_scaling_list(size)?;
                }
            }
        }
    }

    let _log2_max_frame_num_minus4 = r.read_ue()?;
    let pic_order_cnt_type = r.read_ue()?;
    if pic_order_cnt_type == 0 {
        let _log2_max_pic_order_cnt_lsb_minus4 = r.read_ue()?;
    } else if pic_order_cnt_type == 1 {
        let _delta_pic_order_always_zero_flag = r.read_bit()?;
        let _offset_for_non_ref_pic = r.read_se()?;
        let _offset_for_top_to_bottom_field = r.read_se()?;
        let num_ref_frames_in_poc_cycle = r.read_ue()?;
        for _ in 0..num_ref_frames_in_poc_cycle {
            let _ = r.read_se()?;
        }
    }

    let _max_num_ref_frames = r.read_ue()?;
    let _gaps_in_frame_num_value_allowed_flag = r.read_bit()?;
    let pic_width_in_mbs_minus1 = r.read_ue()?;
    let pic_height_in_map_units_minus1 = r.read_ue()?;
    let frame_mbs_only_flag = r.read_bit()?;
    if frame_mbs_only_flag == 0 {
        let _mb_adaptive_frame_field_flag = r.read_bit()?;
    }
    let _direct_8x8_inference_flag = r.read_bit()?;
    let frame_cropping_flag = r.read_bit()?;

    let (crop_left, crop_right, crop_top, crop_bottom) = if frame_cropping_flag != 0 {
        (r.read_ue()?, r.read_ue()?, r.read_ue()?, r.read_ue()?)
    } else {
        (0, 0, 0, 0)
    };

    let (crop_unit_x, crop_unit_y) = if separate_colour_plane_flag != 0 || chroma_format_idc == 0 {
        (1, 2 - frame_mbs_only_flag)
    } else {
        let sub_width_c = if chroma_format_idc == 3 { 1 } else { 2 };
        let sub_height_c = if chroma_format_idc == 1 { 2 } else { 1 };
        (sub_width_c, sub_height_c * (2 - frame_mbs_only_flag))
    };

    let raw_w = (pic_width_in_mbs_minus1 + 1) * 16;
    let raw_h = (pic_height_in_map_units_minus1 + 1) * (2 - frame_mbs_only_flag) * 16;
    let width = raw_w.checked_sub((crop_left + crop_right) * crop_unit_x)?;
    let height = raw_h.checked_sub((crop_top + crop_bottom) * crop_unit_y)?;

    Some(SpsInfo {
        profile_idc,
        level_idc,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_1920x1080_baseline_sps_with_crop() {
        // Standard Constrained Baseline 1920x1080 SPS (120x68 MBs, crop_bottom=4 -> 1088-8=1080)
        let au = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xc0, 0x28, 0xd9, 0x00, 0x78, 0x02, 0x27, 0xe5,
            0x84, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xf0, 0x3c, 0x60, 0xc9,
            0x20, 0x00, 0x00, 0x00, 0x01, 0x68, 0xce, 0x38, 0x80, 0x00, 0x00, 0x01, 0x65, 0x88,
            0x84,
        ];
        let parsed = parse_access_unit(&au);
        assert!(parsed.has_sps);
        assert!(parsed.has_pps);
        assert!(parsed.has_idr);
        let sps = parsed.sps.expect("SPS must decode");
        assert_eq!(sps.profile_idc, 66);
        assert_eq!((sps.width, sps.height), (1920, 1080));
    }
}
