//! Type 6/7 mesh colour rewriting; coordinates and connection flags stay integer-exact.
//! PDF Reference 1.4, 4.6.3, tables 4.31–4.33. Function-driven meshes are deliberately
//! rejected: converting their corner values would move the function before interpolation.
use crate::{IccError, Result};
use lopdf::{Dictionary, Object};

fn invalid(message: &str) -> IccError {
    IccError::UnsupportedColorSpace(format!("RGB patch mesh: {message}"))
}

struct Bits<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl Bits<'_> {
    fn read(&mut self, n: usize) -> Result<u32> {
        if self.pos + n > self.bytes.len() * 8 {
            return Err(invalid("truncated patch"));
        }
        let mut value = 0;
        for _ in 0..n {
            value = (value << 1) | u32::from((self.bytes[self.pos / 8] >> (7 - self.pos % 8)) & 1);
            self.pos += 1;
        }
        Ok(value)
    }
}
#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    pos: usize,
}
impl Output {
    fn write(&mut self, value: u32, n: usize) {
        for bit in (0..n).rev() {
            if self.pos.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let last = self.bytes.len() - 1;
            self.bytes[last] |= (((value >> bit) & 1) as u8) << (7 - self.pos % 8);
            self.pos += 1;
        }
    }
}

pub(crate) fn convert(
    dict: &mut Dictionary,
    data: &[u8],
    mut transform: impl FnMut(&[u16]) -> Result<Vec<u16>>,
) -> Result<Vec<u8>> {
    let kind = dict.get(b"ShadingType")?.as_i64()?;
    if !matches!(kind, 6 | 7) {
        return Err(invalid("only Type 6/7 patches supported"));
    }
    if dict.has(b"Function") {
        return Err(invalid(
            "function-driven patches require a function-preserving conversion",
        ));
    }
    let coord = dict.get(b"BitsPerCoordinate")?.as_i64()?;
    let component = dict.get(b"BitsPerComponent")?.as_i64()?;
    let flag_bits = dict.get(b"BitsPerFlag")?.as_i64()?;
    if !matches!(coord, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32)
        || !matches!(component, 1 | 2 | 4 | 8 | 12 | 16)
        || !matches!(flag_bits, 2 | 4 | 8)
    {
        return Err(invalid("invalid bit widths"));
    }
    let decode = dict.get(b"Decode")?.as_array()?.clone();
    let values = decode
        .iter()
        .map(Object::as_float)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if values.len() != 10
        || values.iter().any(|v| !v.is_finite())
        || values[0] >= values[1]
        || values[2] >= values[3]
    {
        return Err(invalid("invalid RGB Decode array"));
    }
    let mut input = Bits {
        bytes: data,
        pos: 0,
    };
    let mut out = Output::default();
    let mut count = 0;
    while input.pos + 7 < data.len() * 8 {
        let raw_flag = input.read(flag_bits as usize)?;
        let flag = raw_flag & 3;
        if count == 0 && flag != 0 {
            return Err(invalid("first patch must have flag 0"));
        }
        out.write(raw_flag, flag_bits as usize);
        let points = if kind == 7 { 16 } else { 12 } - if flag == 0 { 0 } else { 4 };
        for _ in 0..points * 2 {
            out.write(input.read(coord as usize)?, coord as usize);
        }
        let corners = if flag == 0 { 4 } else { 2 };
        let mut rgb = Vec::with_capacity(corners * 3);
        for _ in 0..corners {
            for c in 0..3 {
                let sample =
                    input.read(component as usize)? as f64 / ((1u32 << component) - 1) as f64;
                let lo = values[4 + 2 * c] as f64;
                let hi = values[5 + 2 * c] as f64;
                rgb.push(((lo + sample * (hi - lo)).clamp(0., 1.) * 65535.).round() as u16);
            }
        }
        let cmyk = transform(&rgb)?;
        if cmyk.len() != corners * 4 {
            return Err(invalid("invalid transform output"));
        }
        for value in cmyk {
            out.write(value.into(), 16);
        }
        count += 1;
    }
    if count == 0 {
        return Err(invalid("empty stream"));
    }
    // Only the final partial byte is padding; patch records are bit-packed.
    let remaining = data.len() * 8 - input.pos;
    if remaining > 0 && input.read(remaining)? != 0 {
        return Err(invalid("nonzero trailing partial patch"));
    }
    let mut output_decode = decode[..4].to_vec();
    for _ in 0..4 {
        output_decode.extend([0.into(), 1.into()]);
    }
    dict.set("Decode", output_decode);
    dict.set("BitsPerComponent", 16);
    dict.set("ColorSpace", Object::Name(b"DeviceCMYK".to_vec()));
    Ok(out.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;
    #[test]
    fn packed_patches_preserve_all_coordinates_flags_and_decode() {
        for kind in [6, 7] {
            for coord in [1, 2, 4, 8, 12, 16, 24, 32] {
                for flags in [2, 4, 8] {
                    let mut dict = dictionary! {"ShadingType"=>kind, "BitsPerCoordinate"=>coord,
                    "BitsPerComponent"=>8, "BitsPerFlag"=>flags,
                    "Decode"=>vec![(-17).into(),72.into(),(-29).into(),100.into(),1.into(),0.into(),0.into(),1.into(),0.into(),1.into()]};
                    let mut source = Output::default();
                    let mut coordinates = vec![];
                    for flag in [0, 1, 2, 3] {
                        source.write(flag, flags as usize);
                        let n = (if kind == 7 { 16 } else { 12 }) - if flag == 0 { 0 } else { 4 };
                        for i in 0..n * 2 {
                            let v = (i as u32).wrapping_mul(7919) & (u32::MAX >> (32 - coord));
                            coordinates.push(v);
                            source.write(v, coord as usize);
                        }
                        for _ in 0..if flag == 0 { 4 } else { 2 } {
                            for v in [255, 128, 0] {
                                source.write(v, 8);
                            }
                        }
                    }
                    let output = convert(&mut dict, &source.bytes, |rgb| {
                        assert!(rgb.chunks_exact(3).all(|v| v == [0, 32896, 0]));
                        Ok(rgb.chunks_exact(3).flat_map(|_| [11, 22, 33, 44]).collect())
                    })
                    .unwrap();
                    let mut reader = Bits {
                        bytes: &output,
                        pos: 0,
                    };
                    let mut expected = coordinates.into_iter();
                    for flag in [0, 1, 2, 3] {
                        assert_eq!(reader.read(flags as usize).unwrap(), flag);
                        let n = (if kind == 7 { 16 } else { 12 }) - if flag == 0 { 0 } else { 4 };
                        for _ in 0..n * 2 {
                            assert_eq!(
                                reader.read(coord as usize).unwrap(),
                                expected.next().unwrap()
                            );
                        }
                        for _ in 0..if flag == 0 { 4 } else { 2 } {
                            for v in [11, 22, 33, 44] {
                                assert_eq!(reader.read(16).unwrap(), v);
                            }
                        }
                    }
                    assert_eq!(dict.get(b"Decode").unwrap().as_array().unwrap().len(), 12);
                }
            }
        }
    }
    #[test]
    fn malformed_or_function_driven_patches_fail() {
        let mut d = dictionary! {"ShadingType"=>7,"BitsPerCoordinate"=>32,"BitsPerComponent"=>8,"BitsPerFlag"=>8,
        "Decode"=>vec![0.into(),1.into(),0.into(),1.into(),0.into(),1.into(),0.into(),1.into(),0.into(),1.into()]};
        for bytes in [vec![], vec![1; 141], vec![0; 140]] {
            assert!(convert(&mut d.clone(), &bytes, |_| Ok(vec![])).is_err());
        }
        d.set("Function", Dictionary::new());
        assert!(
            convert(&mut d, &[0; 141], |_| Ok(vec![]))
                .unwrap_err()
                .to_string()
                .contains("function-preserving")
        );
    }
}
