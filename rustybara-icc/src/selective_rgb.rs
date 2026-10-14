//! RGB-only conversion. Preserve the PDF object model instead of re-distilling
//! existing CMYK, named colorants, overprint, transparency and text geometry.
//! Unsupported RGB encodings fail atomically, never fall back to pdfwrite.
use crate::{IccError, RenderingIntent, Result};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, content::Content};
use std::collections::HashMap;

fn unsupported(s: impl Into<String>) -> IccError {
    IccError::UnsupportedColorSpace(s.into())
}

#[cfg(all(test, feature = "bundled-profiles"))]
mod tests {
    use super::*;
    use lopdf::dictionary;
    fn fixture(bytes: &[u8], resources: Dictionary) -> (Document, ObjectId) {
        let mut d = Document::with_version("1.7");
        let pages = d.new_object_id();
        let stream = d.add_object(Stream::new(Dictionary::new(), bytes.to_vec()));
        let page = d.add_object(dictionary! {"Type"=>"Page", "Parent"=>pages,
            "MediaBox"=>vec![0.into(),0.into(),72.into(),72.into()], "Resources"=>resources,"Contents"=>stream});
        d.objects.insert(
            pages,
            dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1}.into(),
        );
        let root = d.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        d.trailer.set("Root", root);
        (d, page)
    }
    fn run(d: &mut Document, fixed: Option<RenderingIntent>) -> Result<()> {
        convert_rgb_to_cmyk(
            d,
            &crate::profiles::ADOBE_RGB_1998.bytes,
            &crate::profiles::COATED_FOGRA_39.bytes,
            fixed,
        )
    }
    fn ops(d: &Document, p: ObjectId) -> Content<Vec<lopdf::content::Operation>> {
        Content::decode(&d.get_page_content(p).unwrap()).unwrap()
    }
    #[test]
    fn explicit_bpc_policy_changes_rgb_shadows_but_preserves_cmyk_and_geometry() {
        let (source, p) = fixture(
            b"0 1 1 0 k 0 0 72 72 re f 0.1 0.1 0.1 rg 1 2 30 40 re f 0.3 0.2 0.1 rg 4 5 6 7 re f",
            Dictionary::new(),
        );
        let mut default = source.clone();
        run(&mut default, Some(RenderingIntent::RelativeColorimetric)).unwrap();
        let convert = |enabled| {
            let mut d = source.clone();
            convert_rgb_to_cmyk_with_bpc(
                &mut d,
                &crate::profiles::ADOBE_RGB_1998.bytes,
                &crate::profiles::COATED_FOGRA_39.bytes,
                Some(RenderingIntent::RelativeColorimetric),
                enabled,
            )
            .unwrap();
            d
        };
        let on = convert(true);
        let off = convert(false);
        let a = ops(&on, p);
        let b = ops(&off, p);
        assert_eq!(ops(&default, p).encode().unwrap(), a.encode().unwrap());
        assert_ne!(a.encode().unwrap(), b.encode().unwrap());
        assert_eq!(a.operations.len(), b.operations.len());
        assert_eq!(a.operations[0].operands, b.operations[0].operands);
        for (left, right) in a.operations.iter().zip(&b.operations) {
            assert_eq!(left.operator, right.operator);
            if left.operator != "k" {
                assert_eq!(left.operands, right.operands);
            }
        }
        assert_eq!(
            on.get_dictionary(p).unwrap().get(b"MediaBox").unwrap(),
            off.get_dictionary(p).unwrap().get(b"MediaBox").unwrap()
        );
    }

    #[test]
    fn vector_colors_do_not_collapse_to_eight_bit_steps() {
        let (mut d, p) = fixture(
            b"0.5000 0.2 0.1 rg 0 0 10 10 re f 0.5004 0.2 0.1 rg 10 0 10 10 re f",
            Dictionary::new(),
        );
        run(&mut d, Some(RenderingIntent::RelativeColorimetric)).unwrap();
        let c = ops(&d, p);
        let colors: Vec<_> = c
            .operations
            .iter()
            .filter(|op| op.operator == "k")
            .collect();
        assert_eq!(colors.len(), 2);
        assert_ne!(colors[0].operands, colors[1].operands);
        assert_eq!(c.operations[1].operator, "re");
        assert_eq!(c.operations[4].operator, "re");
        assert!(precise_sample(f32::NAN).is_err());
        assert!(precise_sample(f32::INFINITY).is_err());
    }

    #[test]
    fn rgb_gradient_uses_big_endian_sixteen_bit_samples() {
        let function = dictionary! {"FunctionType"=>2, "Domain"=>vec![0.into(),1.into()],
        "C0"=>vec![0.5.into(),0.2.into(),0.1.into()],
        "C1"=>vec![0.5004.into(),0.2.into(),0.1.into()],"N"=>1};
        let shade = dictionary! {"ShadingType"=>2,"ColorSpace"=>"DeviceRGB",
        "Coords"=>vec![0.into(),0.into(),72.into(),0.into()],"Function"=>function};
        let (mut d, p) = fixture(b"/S sh", dictionary! {"Shading"=>dictionary! {"S"=>shade}});
        run(&mut d, None).unwrap();
        let content = ops(&d, p);
        let resources = d
            .get_dictionary(p)
            .unwrap()
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap();
        let shades = resources.get(b"Shading").unwrap().as_dict().unwrap();
        let shade = shades
            .get(content.operations[0].operands[0].as_name().unwrap())
            .unwrap()
            .as_dict()
            .unwrap();
        let f = d
            .get_object(shade.get(b"Function").unwrap().as_reference().unwrap())
            .unwrap()
            .as_stream()
            .unwrap();
        assert_eq!(f.dict.get(b"BitsPerSample").unwrap().as_i64().unwrap(), 16);
        let bytes = f.get_plain_content().unwrap();
        assert_eq!(bytes.len(), 4096 * 4 * 2);
        let (mut expected, page) = fixture(b"0.5 0.2 0.1 rg 0.5004 0.2 0.1 rg", Dictionary::new());
        run(&mut expected, None).unwrap();
        let expected = ops(&expected, page);
        for (start, op) in [
            (0, &expected.operations[0]),
            (4095 * 8, &expected.operations[1]),
        ] {
            for (channel, value) in op.operands.iter().enumerate() {
                let offset = start + channel * 2;
                let sample = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as f32 / 65535.;
                assert!((sample - value.as_float().unwrap()).abs() < 0.000001);
            }
        }
    }

    #[test]
    fn mesh_streams_convert_atomically_and_leave_non_rgb_meshes_untouched() {
        let mut data = vec![0]; // One independent tensor-product patch.
        for i in 0..32u32 {
            data.extend(i.wrapping_mul(1234567).to_be_bytes());
        }
        data.extend([128, 51, 26].repeat(4));
        let mut shade = Stream::new(
            dictionary! {"ShadingType"=>7,"ColorSpace"=>"DeviceRGB",
            "BitsPerCoordinate"=>32,"BitsPerFlag"=>8,"BitsPerComponent"=>8,
            "Decode"=>vec![(-100).into(),100.into(),(-200).into(),200.into(),0.into(),1.into(),0.into(),1.into(),0.into(),1.into()],
            "Background"=>vec![0.5.into(),0.2.into(),0.1.into()],"AntiAlias"=>true},
            data.clone(),
        );
        shade.compress().unwrap();
        let (mut d, p) = fixture(
            b"/Perceptual ri /S sh",
            dictionary! {"Shading"=>dictionary! {"S"=>shade.clone()}},
        );
        run(&mut d, None).unwrap();
        let resources = d
            .get_dictionary(p)
            .unwrap()
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap();
        let content = ops(&d, p);
        let converted = d
            .dereference(
                resources
                    .get(b"Shading")
                    .unwrap()
                    .as_dict()
                    .unwrap()
                    .get(
                        content.operations.last().unwrap().operands[0]
                            .as_name()
                            .unwrap(),
                    )
                    .unwrap(),
            )
            .unwrap()
            .1
            .as_stream()
            .unwrap();
        let bytes = converted.get_plain_content().unwrap();
        assert_eq!(&bytes[..129], &data[..129]);
        assert_eq!(bytes.len(), 129 + 32);
        assert_eq!(
            converted
                .dict
                .get(b"Background")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            4
        );
        let (mut expected, p2) = fixture(
            b"/Perceptual ri 0.5019608 0.2 0.101960786 rg",
            Dictionary::new(),
        );
        run(&mut expected, None).unwrap();
        let colors = ops(&expected, p2)
            .operations
            .last()
            .unwrap()
            .operands
            .clone();
        for (c, color) in colors.iter().enumerate() {
            let actual =
                u16::from_be_bytes([bytes[129 + 2 * c], bytes[130 + 2 * c]]) as f32 / 65535.;
            assert!((actual - color.as_float().unwrap()).abs() < 0.000001);
        }
        // Non-RGB stream shadings must bypass the RGB parser, including functions.
        shade
            .dict
            .set("ColorSpace", Object::Name(b"DeviceCMYK".to_vec()));
        let (mut d, p) = fixture(
            b"/S sh",
            dictionary! {"Shading"=>dictionary! {"S"=>shade.clone()}},
        );
        run(&mut d, None).unwrap();
        let resources = d
            .get_dictionary(p)
            .unwrap()
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap();
        let shades = resources.get(b"Shading").unwrap().as_dict().unwrap();
        assert!(
            shades
                .iter()
                .any(|(_, o)| o == &Object::Stream(shade.clone()))
        );
        shade
            .dict
            .set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
        shade.set_plain_content(vec![0; 3]);
        let (mut d, _) = fixture(
            b"0.5 0.2 0.1 rg /S sh",
            dictionary! {"Shading"=>dictionary! {"S"=>shade}},
        );
        let before = d.objects.clone();
        assert!(run(&mut d, None).is_err());
        assert_eq!(d.objects, before);
    }
    #[test]
    fn cmyk_and_named_inks_are_not_redistilled() {
        let colors = dictionary! {"Ink"=>Object::Array(vec!["Separation".into(),"All".into(),"DeviceCMYK".into(),
        dictionary! {"FunctionType"=>2,"Domain"=>vec![0.into(),1.into()],"C0"=>vec![0.into();4],"C1"=>vec![1.into();4],"N"=>1}.into()])};
        let bytes = b"0 1 1 0 k /Ink CS 1 SCN 0 0 m 72 72 l S";
        let (mut d, p) = fixture(bytes, dictionary! {"ColorSpace"=>colors});
        let before = ops(&d, p).encode().unwrap();
        run(&mut d, None).unwrap();
        assert_eq!(before, ops(&d, p).encode().unwrap());
    }
    #[test]
    fn intent_changed_after_rgb_selector_refreshes_paint() {
        let (mut d, p) = fixture(
            b"0.8 0.1 0.4 rg /Perceptual ri 0 0 72 72 re f",
            Dictionary::new(),
        );
        run(&mut d, None).unwrap();
        let c = ops(&d, p);
        assert_eq!(c.operations[1].operator, "ri");
        assert_eq!(c.operations[2].operator, "k");
        let (mut expected, p2) = fixture(b"/Perceptual ri 0.8 0.1 0.4 rg", Dictionary::new());
        run(&mut expected, None).unwrap();
        assert_eq!(
            c.operations[2].operands,
            ops(&expected, p2).operations[1].operands
        );
    }
    #[test]
    fn fixed_intent_overrides_object_intent_and_q_restores() {
        let (mut d, p) = fixture(
            b"0.8 0.1 0.4 rg q /Perceptual ri Q /Saturation ri",
            Dictionary::new(),
        );
        run(&mut d, Some(RenderingIntent::RelativeColorimetric)).unwrap();
        let c = ops(&d, p);
        let paints: Vec<_> = c.operations.iter().filter(|o| o.operator == "k").collect();
        assert_eq!(paints.len(), 3);
        assert!(paints.iter().all(|o| o.operands == paints[0].operands));
    }
    #[test]
    fn unsupported_content_is_atomic() {
        let (mut d, _) = fixture(b"0.1 0.2 0.3 rg Q", Dictionary::new());
        let before = d.objects.clone();
        assert!(run(&mut d, None).is_err());
        assert_eq!(before, d.objects);
    }
    #[test]
    fn default_cmyk_cannot_reinterpret_converted_values() {
        let (mut d, _) = fixture(
            b"0.1 0.2 0.3 rg",
            dictionary! {"ColorSpace"=>dictionary! {"DefaultCMYK"=>"DeviceCMYK"}},
        );
        let before = d.objects.clone();
        assert!(run(&mut d, None).is_err());
        assert_eq!(before, d.objects);
    }
    #[test]
    fn production_bpc_default_matches_explicit_enabled_policy() {
        let (mut a, p) = fixture(b"0.1 0.2 0.3 rg", Dictionary::new());
        let mut b = a.clone();
        run(&mut a, None).unwrap();
        convert_rgb_to_cmyk_with_bpc(
            &mut b,
            &crate::profiles::ADOBE_RGB_1998.bytes,
            &crate::profiles::COATED_FOGRA_39.bytes,
            None,
            true,
        )
        .unwrap();
        assert_eq!(ops(&a, p).encode().unwrap(), ops(&b, p).encode().unwrap());
    }
    #[test]
    fn image_decode_and_intent_are_respected_without_jpeg_roundtrip() {
        let image = Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>1,"Height"=>1,
            "ColorSpace"=>"DeviceRGB","BitsPerComponent"=>8,"Intent"=>"Perceptual",
            "Decode"=>vec![1.into(),0.into(),1.into(),0.into(),1.into(),0.into()]},
            vec![51, 229, 153],
        );
        let (mut d, p) = fixture(
            b"/Im Do",
            dictionary! {"XObject"=>dictionary! {"Im"=>image}},
        );
        run(&mut d, None).unwrap();
        let r = d
            .get_dictionary(p)
            .unwrap()
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap();
        let objects = r.get(b"XObject").unwrap().as_dict().unwrap();
        assert_eq!(objects.len(), 1);
        let s = d
            .dereference(objects.iter().next().unwrap().1)
            .unwrap()
            .1
            .as_stream()
            .unwrap();
        assert_eq!(
            s.dict.get(b"ColorSpace").unwrap().as_name().unwrap(),
            b"DeviceCMYK"
        );
        assert!(!s.dict.has(b"Decode"));
        let (mut expected, p2) =
            fixture(b"/Perceptual ri 0.8 0.101960786 0.4 rg", Dictionary::new());
        run(&mut expected, None).unwrap();
        let values: Vec<u8> = ops(&expected, p2)
            .operations
            .last()
            .unwrap()
            .operands
            .iter()
            .map(|v| (v.as_float().unwrap() * 255.).round() as u8)
            .collect();
        assert_eq!(s.get_plain_content().unwrap(), values);
    }
    #[test]
    fn form_inherits_intent_and_changes_do_not_mutate_shared_source() {
        let form = Stream::new(
            dictionary! {"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),72.into(),72.into()]},
            b"0.8 0.1 0.4 rg 0 0 72 72 re f".to_vec(),
        );
        let (mut d, p) = fixture(
            b"/Perceptual ri /Fm Do /Saturation ri /Fm Do",
            dictionary! {"XObject"=>dictionary! {"Fm"=>form}},
        );
        run(&mut d, None).unwrap();
        let r = d
            .get_dictionary(p)
            .unwrap()
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap();
        assert_eq!(r.get(b"XObject").unwrap().as_dict().unwrap().len(), 2);
    }
}

#[derive(Clone)]
struct State {
    intent: RenderingIntent,
    fill: Option<Vec<u8>>,
    stroke: Option<Vec<u8>>,
    fill_values: Vec<u16>,
    stroke_values: Vec<u16>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            intent: RenderingIntent::RelativeColorimetric,
            fill: None,
            stroke: None,
            fill_values: vec![0; 3],
            stroke_values: vec![0; 3],
        }
    }
}

fn intent(object: &Object) -> Result<RenderingIntent> {
    match object.as_name()? {
        b"Perceptual" => Ok(RenderingIntent::Perceptual),
        b"RelativeColorimetric" => Ok(RenderingIntent::RelativeColorimetric),
        b"Saturation" => Ok(RenderingIntent::Saturation),
        b"AbsoluteColorimetric" => Ok(RenderingIntent::AbsoluteColorimetric),
        name => Err(unsupported(format!(
            "Unknown PDF rendering intent {}",
            String::from_utf8_lossy(name)
        ))),
    }
}

type Transform = lcms2::Transform<u8, u8>;
type PreciseTransform = lcms2::Transform<[u16; 3], [u16; 4]>;

fn precise_sample(value: f32) -> Result<u16> {
    if !value.is_finite() {
        return Err(unsupported("Non-finite RGB color component"));
    }
    Ok((value.clamp(0., 1.) * 65535.).round() as u16)
}

struct Converter<'a> {
    doc: &'a mut Document,
    source: &'a [u8],
    destination: &'a [u8],
    fixed: Option<RenderingIntent>,
    black_point_compensation: bool,
    transforms: HashMap<(Vec<u8>, u8), Transform>,
    precise_transforms: HashMap<(Vec<u8>, u8), PreciseTransform>,
    images: HashMap<(ObjectId, u8, Vec<u8>), Object>,
    active: Vec<ObjectId>,
    serial: usize,
    depth: usize,
}

/// Convert only RGB paint and RGB images. None resolves PDF `ri`, ExtGState RI,
/// inherited Form intent and Image Intent. Some explicitly overrides them.
/// All changes commit together; an error leaves the caller's document intact.
pub fn convert_rgb_to_cmyk(
    doc: &mut Document,
    source: &[u8],
    destination: &[u8],
    fixed: Option<RenderingIntent>,
) -> Result<()> {
    convert_rgb_to_cmyk_with_bpc(doc, source, destination, fixed, true)
}

/// Explicit BPC policy for controlled engine comparisons. The production entry
/// point keeps BPC enabled; callers must not silently change a user's preset.
pub fn convert_rgb_to_cmyk_with_bpc(
    doc: &mut Document,
    source: &[u8],
    destination: &[u8],
    fixed: Option<RenderingIntent>,
    black_point_compensation: bool,
) -> Result<()> {
    if source.get(16..20) != Some(b"RGB ") || destination.get(16..20) != Some(b"CMYK") {
        return Err(unsupported(
            "Selective conversion requires RGB source and CMYK destination profiles",
        ));
    }
    let mut working = doc.clone();
    let mut c = Converter {
        doc: &mut working,
        source,
        destination,
        fixed,
        black_point_compensation,
        transforms: HashMap::new(),
        precise_transforms: HashMap::new(),
        images: HashMap::new(),
        active: Vec::new(),
        serial: 0,
        depth: 0,
    };
    // Validate both ICCs even when the PDF happens to contain no RGB content.
    c.convert(&[0, 0, 0], source, RenderingIntent::RelativeColorimetric)?;
    for id in c.doc.get_pages().values().copied().collect::<Vec<_>>() {
        let resources = c.page_resources(id)?;
        let bytes = c.doc.get_page_content(id)?;
        let (bytes, resources) = c.content(&bytes, resources, State::default())?;
        let stream = c.doc.add_object(Stream::new(Dictionary::new(), bytes));
        let page = c.doc.get_dictionary_mut(id)?;
        page.set("Contents", stream);
        page.set("Resources", resources);
    }
    working.prune_objects();
    *doc = working;
    Ok(())
}

impl Converter<'_> {
    fn resolved(&self, o: &Object) -> Result<Object> {
        Ok(self.doc.dereference(o)?.1.clone())
    }
    fn dictionary(&self, o: &Object) -> Result<Dictionary> {
        Ok(self.resolved(o)?.as_dict()?.clone())
    }
    fn page_resources(&self, mut id: ObjectId) -> Result<Dictionary> {
        for _ in 0..128 {
            let d = self.doc.get_dictionary(id)?;
            if let Ok(r) = d.get(b"Resources") {
                return self.dictionary(r);
            }
            id = d.get(b"Parent")?.as_reference()?;
        }
        Err(unsupported("Cyclic page resource inheritance"))
    }
    fn convert(&mut self, samples: &[u8], source: &[u8], ri: RenderingIntent) -> Result<Vec<u8>> {
        let ri = self.fixed.unwrap_or(ri);
        let key = (source.to_vec(), ri as u8);
        if !self.transforms.contains_key(&key) {
            let src =
                lcms2::Profile::new_icc(source).map_err(|e| IccError::Profile(e.to_string()))?;
            let dst = lcms2::Profile::new_icc(self.destination)
                .map_err(|e| IccError::Profile(e.to_string()))?;
            let t = lcms2::Transform::new_flags(
                &src,
                lcms2::PixelFormat::RGB_8,
                &dst,
                lcms2::PixelFormat::CMYK_8,
                ri.into(),
                if self.black_point_compensation {
                    lcms2::Flags::BLACKPOINT_COMPENSATION
                } else {
                    lcms2::Flags::default()
                },
            )
            .map_err(|e| IccError::Transform(e.to_string()))?;
            self.transforms.insert(key.clone(), t);
        }
        if !samples.len().is_multiple_of(3) {
            return Err(unsupported("Malformed RGB samples"));
        }
        let mut output = vec![0; samples.len() / 3 * 4];
        self.transforms[&key].transform_pixels(samples, &mut output);
        Ok(output)
    }
    // PDF vector/gradient colors are real numbers, not 8-bit image samples.
    // Keep 16-bit precision through the transform and serialize normalized
    // PDF values (or big-endian 16-bit sampled functions) only at the boundary.
    fn convert_precise(
        &mut self,
        samples: &[u16],
        source: &[u8],
        ri: RenderingIntent,
    ) -> Result<Vec<u16>> {
        if !samples.len().is_multiple_of(3) {
            return Err(unsupported("Malformed RGB samples"));
        }
        let ri = self.fixed.unwrap_or(ri);
        let key = (source.to_vec(), ri as u8);
        if !self.precise_transforms.contains_key(&key) {
            let src =
                lcms2::Profile::new_icc(source).map_err(|e| IccError::Profile(e.to_string()))?;
            let dst = lcms2::Profile::new_icc(self.destination)
                .map_err(|e| IccError::Profile(e.to_string()))?;
            let transform = lcms2::Transform::new_flags(
                &src,
                lcms2::PixelFormat::RGB_16,
                &dst,
                lcms2::PixelFormat::CMYK_16,
                ri.into(),
                if self.black_point_compensation {
                    lcms2::Flags::BLACKPOINT_COMPENSATION
                } else {
                    lcms2::Flags::default()
                },
            )
            .map_err(|e| IccError::Transform(e.to_string()))?;
            self.precise_transforms.insert(key.clone(), transform);
        }
        let input: Vec<[u16; 3]> = samples
            .chunks_exact(3)
            .map(|v| [v[0], v[1], v[2]])
            .collect();
        let mut output = vec![[0; 4]; input.len()];
        self.precise_transforms[&key].transform_pixels(&input, &mut output);
        Ok(output.into_iter().flatten().collect())
    }
    fn rgb(&self, cs: &Object, resources: &Dictionary, depth: usize) -> Result<Option<Vec<u8>>> {
        if depth > 32 {
            return Err(unsupported("Cyclic color space"));
        }
        let cs = self.resolved(cs)?;
        match &cs {
            Object::Name(n) if n == b"DeviceRGB" || n == b"RGB" => {
                if let Ok(spaces) = resources.get(b"ColorSpace") {
                    let spaces = self.dictionary(spaces)?;
                    if let Ok(default) = spaces.get(b"DefaultRGB") {
                        return self.rgb(default, &Dictionary::new(), depth + 1);
                    }
                }
                Ok(Some(self.source.to_vec()))
            }
            Object::Name(n)
                if !matches!(
                    n.as_slice(),
                    b"DeviceCMYK" | b"CMYK" | b"DeviceGray" | b"G" | b"Pattern"
                ) =>
            {
                let spaces = self.dictionary(resources.get(b"ColorSpace")?)?;
                self.rgb(spaces.get(n)?, resources, depth + 1)
            }
            Object::Array(a) if a.first().and_then(|o| o.as_name().ok()) == Some(b"ICCBased") => {
                let profile =
                    self.resolved(a.get(1).ok_or_else(|| unsupported("Missing ICC profile"))?)?;
                let stream = profile.as_stream()?;
                if stream.dict.get(b"N")?.as_i64()? == 3 {
                    Ok(Some(stream.get_plain_content()?))
                } else {
                    Ok(None)
                }
            }
            Object::Array(a) if a.first().and_then(|o| o.as_name().ok()) == Some(b"CalRGB") => {
                Err(unsupported(
                    "CalRGB needs a calibrated transform; selective conversion stopped without changing the PDF",
                ))
            }
            _ => Ok(None),
        }
    }
    fn content(
        &mut self,
        bytes: &[u8],
        resources: Dictionary,
        inherited: State,
    ) -> Result<(Vec<u8>, Dictionary)> {
        if self.depth >= 64 || self.serial > 100_000 {
            return Err(unsupported("Conversion resource nesting/count limit"));
        }
        self.depth += 1;
        let result = self.content_inner(bytes, resources, inherited);
        self.depth -= 1;
        result
    }
    fn content_inner(
        &mut self,
        bytes: &[u8],
        mut resources: Dictionary,
        inherited: State,
    ) -> Result<(Vec<u8>, Dictionary)> {
        if resources
            .get(b"ColorSpace")
            .ok()
            .map(|v| self.dictionary(v))
            .transpose()?
            .is_some_and(|d| d.has(b"DefaultCMYK"))
        {
            return Err(unsupported(
                "DefaultCMYK would reinterpret converted device values; selective conversion stopped",
            ));
        }
        let mut content = Content::decode(bytes)?;
        let mut state = inherited;
        let mut stack = Vec::new();
        let mut output = Vec::new();
        for mut op in std::mem::take(&mut content.operations) {
            let required = match op.operator.as_str() {
                "cs" | "CS" | "ri" | "gs" | "Do" | "sh" => Some(1),
                "rg" | "RG" => Some(3),
                "k" | "K" => Some(4),
                "g" | "G" => Some(1),
                _ => None,
            };
            if required.is_some_and(|n| op.operands.len() != n) {
                return Err(unsupported(format!(
                    "Invalid {} operand count",
                    op.operator
                )));
            }
            match op.operator.as_str() {
                "q" => stack.push(state.clone()),
                "Q" => {
                    state = stack
                        .pop()
                        .ok_or_else(|| unsupported("Unbalanced graphics state"))?
                }
                "ri" => {
                    state.intent = intent(
                        op.operands
                            .first()
                            .ok_or_else(|| unsupported("Missing intent"))?,
                    )?
                }
                "gs" => {
                    let mut states = self.dictionary(resources.get(b"ExtGState")?)?;
                    let name = op.operands[0].as_name()?;
                    let mut gs = self.dictionary(states.get(name)?)?;
                    if let Ok(ri) = gs.get(b"RI") {
                        state.intent = intent(ri)?;
                    }
                    if let Ok(mask) = gs.get(b"SMask") {
                        if let Ok(mut mask) = self.dictionary(mask) {
                            if let Ok(form) = mask.get(b"G") {
                                let form = self.xobject(form, &resources, state.clone())?;
                                mask.set("G", form);
                                gs.set("SMask", mask);
                            }
                        }
                    }
                    self.serial += 1;
                    let new_name = format!("RBgs{}", self.serial);
                    states.set(new_name.as_bytes(), gs);
                    resources.set("ExtGState", states);
                    op.operands[0] = Object::Name(new_name.into_bytes());
                }
                "cs" | "CS" => {
                    let rgb = self.rgb(&op.operands[0], &resources, 0)?;
                    if op.operator == "cs" {
                        state.fill = rgb;
                        state.fill_values = vec![0; 3];
                    } else {
                        state.stroke = rgb;
                        state.stroke_values = vec![0; 3];
                    }
                    // Retain the source cs selector: sc/scn below become k/K.
                }
                "rg" | "RG" => {
                    let rgb = self.rgb(&Object::Name(b"DeviceRGB".to_vec()), &resources, 0)?;
                    if op.operator == "rg" {
                        state.fill = rgb;
                    } else {
                        state.stroke = rgb;
                    }
                }
                "k" | "g" => state.fill = None,
                "K" | "G" => state.stroke = None,
                "Do" => {
                    let mut objects = self.dictionary(resources.get(b"XObject")?)?;
                    let old = objects.get(op.operands[0].as_name()?)?.clone();
                    let replacement = self.xobject(&old, &resources, state.clone())?;
                    self.serial += 1;
                    let name = format!("RBrgb{}", self.serial);
                    objects.set(name.as_bytes(), replacement);
                    resources.set("XObject", objects);
                    op.operands[0] = Object::Name(name.into_bytes());
                }
                "BI" => {
                    return Err(unsupported(
                        "Inline images require expansion before selective RGB conversion",
                    ));
                }
                "sh" => {
                    let mut shades = self.dictionary(resources.get(b"Shading")?)?;
                    let shade = shades.get(op.operands[0].as_name()?)?.clone();
                    let shade = self.shading(&shade, &resources, state.intent)?;
                    self.serial += 1;
                    let name = format!("RBshade{}", self.serial);
                    shades.set(name.as_bytes(), shade);
                    resources.set("Shading", shades);
                    op.operands[0] = Object::Name(name.into_bytes());
                }
                "scn" | "SCN" if op.operands.last().is_some_and(|o| o.as_name().is_ok()) => {
                    // Never mistake a pattern name or a DeviceN tint tuple for RGB.
                    let mut patterns = self.dictionary(resources.get(b"Pattern")?)?;
                    let name = op.operands.last().unwrap().as_name()?;
                    let pattern = self.resolved(patterns.get(name)?)?;
                    let replacement = match pattern {
                        Object::Stream(mut s) => {
                            if self.active.len() >= 64 {
                                return Err(unsupported("Pattern nesting limit"));
                            }
                            let r = match s.dict.get(b"Resources") {
                                Ok(r) => self.dictionary(r)?,
                                Err(_) => resources.clone(),
                            };
                            let (bytes, r) =
                                self.content(&s.get_plain_content()?, r, state.clone())?;
                            s.set_plain_content(bytes);
                            s.dict.set("Resources", r);
                            s.compress()?;
                            Object::Reference(self.doc.add_object(s))
                        }
                        Object::Dictionary(mut d) => {
                            let shade =
                                self.shading(d.get(b"Shading")?, &resources, state.intent)?;
                            d.set("Shading", shade);
                            Object::Dictionary(d)
                        }
                        _ => return Err(unsupported("Invalid pattern")),
                    };
                    self.serial += 1;
                    let name = format!("RBpattern{}", self.serial);
                    patterns.set(name.as_bytes(), replacement);
                    resources.set("Pattern", patterns);
                    *op.operands.last_mut().unwrap() = Object::Name(name.into_bytes());
                }
                _ => (),
            }
            let source = match op.operator.as_str() {
                "rg" | "sc" | "scn" | "cs" => state.fill.clone(),
                "RG" | "SC" | "SCN" | "CS" => state.stroke.clone(),
                _ => None,
            };
            if let Some(source) = source {
                if matches!(op.operator.as_str(), "cs" | "CS") {
                    op.operands = vec![0.into(), 0.into(), 0.into()];
                }
                if op.operands.len() != 3 {
                    return Err(unsupported("RGB paint has wrong component count"));
                }
                let values = op
                    .operands
                    .iter()
                    .map(|v| precise_sample(v.as_float()?))
                    .collect::<Result<Vec<_>>>()?;
                let converted = self.convert_precise(&values, &source, state.intent)?;
                let stroke = matches!(op.operator.as_str(), "RG" | "SC" | "SCN" | "CS");
                if stroke {
                    state.stroke_values = values;
                } else {
                    state.fill_values = values;
                }
                op.operator = if stroke { "K" } else { "k" }.into();
                op.operands = converted
                    .iter()
                    .map(|v| Object::Real(*v as f32 / 65535.))
                    .collect();
            }
            let refresh = matches!(op.operator.as_str(), "ri" | "gs");
            output.push(op);
            // Rendering intent belongs to the painting operation, not the earlier
            // color selector. Refresh retained RGB colors after either RI setter.
            if refresh {
                for (profile, values, operator) in [
                    (&state.fill, &state.fill_values, "k"),
                    (&state.stroke, &state.stroke_values, "K"),
                ] {
                    if let Some(profile) = profile {
                        let converted = self.convert_precise(values, profile, state.intent)?;
                        output.push(lopdf::content::Operation::new(
                            operator,
                            converted
                                .iter()
                                .map(|v| Object::Real(*v as f32 / 65535.))
                                .collect(),
                        ));
                    }
                }
            }
        }
        content.operations = output;
        if !stack.is_empty() {
            return Err(unsupported("Unbalanced graphics state"));
        }
        // Converted Do operations use private names. Drop unused original image
        // references so scanners do not report orphaned RGB artwork as live paint.
        if let Ok(objects) = resources.get(b"XObject") {
            let old = self.dictionary(objects)?;
            let used: std::collections::HashSet<_> = content
                .operations
                .iter()
                .filter(|o| o.operator == "Do")
                .filter_map(|o| o.operands.first()?.as_name().ok())
                .collect();
            let mut clean = Dictionary::new();
            for (name, value) in old.iter() {
                if used.contains(name.as_slice()) {
                    clean.set(name.clone(), value.clone());
                }
            }
            resources.set("XObject", clean);
        }
        Ok((content.encode()?, resources))
    }
    fn evaluate(&self, function: &Object, x: f32, depth: usize) -> Result<Vec<f32>> {
        if depth > 32 {
            return Err(unsupported("Recursive shading function"));
        }
        let object = self.resolved(function)?;
        if let Object::Array(a) = object {
            let mut values = Vec::new();
            for f in a {
                values.extend(self.evaluate(&f, x, depth + 1)?);
            }
            return Ok(values);
        }
        let d = match &object {
            Object::Stream(s) => &s.dict,
            _ => object.as_dict()?,
        };
        let values = |key: &[u8]| -> Result<Vec<f32>> {
            Ok(self
                .resolved(d.get(key)?)?
                .as_array()?
                .iter()
                .map(Object::as_float)
                .collect::<std::result::Result<_, _>>()?)
        };
        let domain = values(b"Domain")?;
        if domain.len() != 2 || domain[0] >= domain[1] {
            return Err(unsupported(
                "Only one-dimensional shading functions are supported",
            ));
        }
        let x = x.clamp(domain[0], domain[1]);
        let mut out = match d.get(b"FunctionType")?.as_i64()? {
            2 => {
                let c0 = if d.has(b"C0") {
                    values(b"C0")?
                } else {
                    vec![0.]
                };
                let c1 = if d.has(b"C1") {
                    values(b"C1")?
                } else {
                    vec![1.]
                };
                if c0.len() != c1.len() {
                    return Err(unsupported("Invalid exponential shading function"));
                }
                let y = x.powf(d.get(b"N")?.as_float()?);
                c0.iter()
                    .zip(c1)
                    .map(|(a, b)| a + y * (b - a))
                    .collect::<Vec<_>>()
            }
            3 => {
                let fs = self.resolved(d.get(b"Functions")?)?;
                let fs = fs.as_array()?;
                let bounds = values(b"Bounds")?;
                let encode = values(b"Encode")?;
                if fs.len() != bounds.len() + 1 || encode.len() != 2 * fs.len() {
                    return Err(unsupported("Invalid stitched function"));
                }
                let i = bounds.iter().position(|b| x < *b).unwrap_or(bounds.len());
                let lo = if i == 0 { domain[0] } else { bounds[i - 1] };
                let hi = if i == bounds.len() {
                    domain[1]
                } else {
                    bounds[i]
                };
                if hi <= lo {
                    return Err(unsupported("Invalid stitched interval"));
                }
                self.evaluate(
                    &fs[i],
                    encode[2 * i] + (x - lo) / (hi - lo) * (encode[2 * i + 1] - encode[2 * i]),
                    depth + 1,
                )?
            }
            _ => {
                return Err(unsupported(
                    "Shading function requires Type 2 or Type 3; no approximate fallback",
                ));
            }
        };
        if let Ok(range) = values(b"Range") {
            if range.len() != out.len() * 2 {
                return Err(unsupported("Invalid function range"));
            }
            for (i, v) in out.iter_mut().enumerate() {
                *v = v.clamp(range[2 * i], range[2 * i + 1]);
            }
        }
        if out.iter().any(|v| !v.is_finite()) {
            return Err(unsupported("Non-finite shading samples"));
        }
        Ok(out)
    }
    fn shading(
        &mut self,
        reference: &Object,
        resources: &Dictionary,
        ri: RenderingIntent,
    ) -> Result<Object> {
        let resolved = self.resolved(reference)?;
        let mut d = match &resolved {
            Object::Stream(stream) => stream.dict.clone(),
            _ => resolved.as_dict()?.clone(),
        };
        let Some(source) = self.rgb(d.get(b"ColorSpace")?, resources, 0)? else {
            return Ok(reference.clone());
        };
        if matches!(d.get(b"ShadingType")?.as_i64()?, 6 | 7) {
            // Resolve indirect Decode arrays, retaining the original coordinate numbers.
            d.set("Decode", self.resolved(d.get(b"Decode")?)?);
            let bytes = resolved.as_stream()?.get_plain_content()?;
            let data = crate::patch_mesh::convert(&mut d, &bytes, |rgb| {
                self.convert_precise(rgb, &source, ri)
            })?;
            if let Ok(background) = d.get(b"Background") {
                let rgb = self
                    .resolved(background)?
                    .as_array()?
                    .iter()
                    .map(|v| precise_sample(v.as_float()?))
                    .collect::<Result<Vec<_>>>()?;
                if rgb.len() != 3 {
                    return Err(unsupported("Invalid RGB shading background"));
                }
                d.set(
                    "Background",
                    self.convert_precise(&rgb, &source, ri)?
                        .iter()
                        .map(|v| Object::Real(*v as f32 / 65535.))
                        .collect::<Vec<_>>(),
                );
            }
            d.remove(b"Filter");
            d.remove(b"DecodeParms");
            let mut stream = Stream::new(d, data);
            stream.compress()?;
            return Ok(self.doc.add_object(stream).into());
        }
        if !matches!(d.get(b"ShadingType")?.as_i64()?, 2 | 3) {
            return Err(unsupported("RGB mesh/function shading is not supported"));
        }
        let domain = match d.get(b"Domain") {
            Ok(o) => self
                .resolved(o)?
                .as_array()?
                .iter()
                .map(Object::as_float)
                .collect::<std::result::Result<Vec<_>, _>>()?,
            Err(_) => vec![0., 1.],
        };
        if domain.len() != 2 || domain[0] >= domain[1] {
            return Err(unsupported("Invalid shading domain"));
        }
        let mut samples = Vec::with_capacity(4096 * 3);
        for i in 0..4096 {
            let rgb = self.evaluate(
                d.get(b"Function")?,
                domain[0] + (domain[1] - domain[0]) * i as f32 / 4095.,
                0,
            )?;
            if rgb.len() != 3 {
                return Err(unsupported("RGB shading must yield three components"));
            }
            samples.extend(
                rgb.iter()
                    .map(|v| precise_sample(*v))
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        let data = self
            .convert_precise(&samples, &source, ri)?
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect();
        let mut f = Dictionary::new();
        f.set("FunctionType", 0);
        f.set("Size", vec![4096.into()]);
        f.set("BitsPerSample", 16);
        f.set("Order", 1);
        f.set(
            "Domain",
            domain.iter().map(|v| Object::Real(*v)).collect::<Vec<_>>(),
        );
        f.set(
            "Range",
            vec![
                0.into(),
                1.into(),
                0.into(),
                1.into(),
                0.into(),
                1.into(),
                0.into(),
                1.into(),
            ],
        );
        let mut function = Stream::new(f, data);
        function.compress()?;
        d.set("Function", self.doc.add_object(function));
        d.set("ColorSpace", Object::Name(b"DeviceCMYK".to_vec()));
        if let Ok(background) = d.get(b"Background") {
            let rgb = self
                .resolved(background)?
                .as_array()?
                .iter()
                .map(|v| precise_sample(v.as_float()?))
                .collect::<Result<Vec<_>>>()?;
            if rgb.len() != 3 {
                return Err(unsupported("Invalid RGB shading background"));
            }
            d.set(
                "Background",
                self.convert_precise(&rgb, &source, ri)?
                    .iter()
                    .map(|v| Object::Real(*v as f32 / 65535.))
                    .collect::<Vec<_>>(),
            );
        }
        Ok(Object::Dictionary(d))
    }
    fn xobject(
        &mut self,
        reference: &Object,
        inherited_resources: &Dictionary,
        state: State,
    ) -> Result<Object> {
        if self.active.len() >= 64 {
            return Err(unsupported("XObject nesting exceeds safe depth"));
        }
        let id = reference.as_reference().ok();
        if id.is_some_and(|id| self.active.contains(&id)) {
            return Err(unsupported("Recursive XObject"));
        }
        let resolved = self.resolved(reference)?;
        let mut stream = resolved.as_stream()?.clone();
        let mut cache_key = None;
        match stream.dict.get(b"Subtype")?.as_name()? {
            b"Form" => {
                if let Some(id) = id {
                    self.active.push(id);
                }
                let resources = match stream.dict.get(b"Resources") {
                    Ok(r) => self.dictionary(r)?,
                    Err(_) => inherited_resources.clone(),
                };
                let (bytes, resources) =
                    self.content(&stream.get_plain_content()?, resources, state)?;
                stream.set_plain_content(bytes);
                stream.dict.set("Resources", resources);
                stream.compress()?;
                if id.is_some() {
                    self.active.pop();
                }
            }
            b"Image" => {
                if stream
                    .dict
                    .get(b"ImageMask")
                    .and_then(Object::as_bool)
                    .unwrap_or(false)
                {
                    return Ok(reference.clone());
                }
                let cs = self.resolved(stream.dict.get(b"ColorSpace")?)?;
                let ri = match stream.dict.get(b"Intent") {
                    Ok(o) => intent(o)?,
                    Err(_) => state.intent,
                };
                let source_profile = self.rgb(&cs, inherited_resources, 0)?;
                let palette_profile = if let Ok(a) = cs.as_array() {
                    if a.first().and_then(|o| o.as_name().ok()) == Some(b"Indexed") {
                        if a.len() != 4 {
                            return Err(unsupported("Malformed Indexed color space"));
                        }
                        self.rgb(&a[1], inherited_resources, 0)?
                    } else {
                        None
                    }
                } else {
                    None
                };
                let Some(profile) = source_profile.as_ref().or(palette_profile.as_ref()) else {
                    return Ok(reference.clone());
                };
                cache_key = id.map(|id| (id, self.fixed.unwrap_or(ri) as u8, profile.clone()));
                if let Some(key) = &cache_key {
                    if let Some(cached) = self.images.get(key) {
                        return Ok(cached.clone());
                    }
                }
                if let Some(source) = self.rgb(&cs, inherited_resources, 0)? {
                    if stream.dict.get(b"BitsPerComponent")?.as_i64()? != 8 {
                        return Err(unsupported("RGB image must use 8-bit samples"));
                    }
                    let width = stream.dict.get(b"Width")?.as_i64()?;
                    let height = stream.dict.get(b"Height")?.as_i64()?;
                    let pixels = width
                        .checked_mul(height)
                        .filter(|n| *n > 0 && *n <= 100_000_000)
                        .ok_or_else(|| unsupported("RGB image exceeds conversion memory limit"))?
                        as usize;
                    if let Ok(mask) = stream.dict.get(b"SMask") {
                        let mask = self.resolved(mask)?;
                        if mask.as_stream()?.dict.has(b"Matte") {
                            return Err(unsupported(
                                "RGB soft-mask Matte requires unpremultiplication before conversion",
                            ));
                        }
                    }
                    let filters = if stream.dict.has(b"Filter") {
                        stream.filters()?
                    } else {
                        vec![]
                    };
                    let mut samples = if filters == vec![b"DCTDecode".as_slice()] {
                        let image = image::load_from_memory(&stream.content)
                            .map_err(|e| IccError::Image(e.to_string()))?;
                        if image.width() as i64 != width
                            || image.height() as i64 != height
                            || image.color().channel_count() != 3
                        {
                            return Err(unsupported(
                                "RGB JPEG dimensions/channels disagree with PDF",
                            ));
                        }
                        image.into_rgb8().into_raw()
                    } else if filters.is_empty()
                        || filters.iter().all(|f| {
                            matches!(*f, b"FlateDecode" | b"ASCII85Decode" | b"ASCIIHexDecode")
                        })
                    {
                        stream.get_plain_content()?
                    } else {
                        return Err(unsupported(format!(
                            "Unsupported RGB image filter {filters:?}"
                        )));
                    };
                    if samples.len() != pixels * 3 {
                        return Err(unsupported("RGB image decoded length mismatch"));
                    }
                    if let Ok(decode) = stream.dict.get(b"Decode") {
                        let d = self.resolved(decode)?;
                        let d = d.as_array()?;
                        if d.len() != 6 {
                            return Err(unsupported("Invalid RGB Decode array"));
                        }
                        let d = d
                            .iter()
                            .map(Object::as_float)
                            .collect::<std::result::Result<Vec<_>, _>>()?;
                        for pixel in samples.chunks_exact_mut(3) {
                            for i in 0..3 {
                                pixel[i] = ((d[i * 2]
                                    + pixel[i] as f32 / 255. * (d[i * 2 + 1] - d[i * 2]))
                                    .clamp(0., 1.)
                                    * 255.)
                                    .round() as u8;
                            }
                        }
                    }
                    if stream
                        .dict
                        .get(b"Mask")
                        .is_ok_and(|v| self.resolved(v).is_ok_and(|v| v.as_array().is_ok()))
                    {
                        return Err(unsupported("RGB color-key mask requires alpha expansion"));
                    }
                    let bytes = self.convert(&samples, &source, ri)?;
                    stream.set_plain_content(bytes);
                    stream.dict.remove(b"Decode");
                    stream.dict.remove(b"DecodeParms");
                    stream
                        .dict
                        .set("ColorSpace", Object::Name(b"DeviceCMYK".to_vec()));
                    stream.compress()?;
                } else if let Ok(a) = cs.as_array() {
                    if a.first().and_then(|o| o.as_name().ok()) == Some(b"Indexed") {
                        if let Some(source) = self.rgb(&a[1], inherited_resources, 0)? {
                            let lookup = self.resolved(&a[3])?;
                            let bytes = match lookup {
                                Object::Stream(s) => s.get_plain_content()?,
                                Object::String(b, _) => b,
                                _ => return Err(unsupported("Invalid indexed lookup")),
                            };
                            let count = a[2].as_i64()? + 1;
                            if !(1..=256).contains(&count) || bytes.len() < count as usize * 3 {
                                return Err(unsupported("Invalid indexed palette"));
                            }
                            let converted =
                                self.convert(&bytes[..count as usize * 3], &source, ri)?;
                            stream.dict.set(
                                "ColorSpace",
                                Object::Array(vec![
                                    Object::Name(b"Indexed".to_vec()),
                                    Object::Name(b"DeviceCMYK".to_vec()),
                                    a[2].clone(),
                                    Object::String(converted, lopdf::StringFormat::Hexadecimal),
                                ]),
                            );
                        }
                    }
                }
            }
            _ => return Err(unsupported("Unsupported XObject subtype")),
        }
        let result = Object::Reference(self.doc.add_object(stream));
        if let Some(key) = cache_key {
            self.images.insert(key, result.clone());
        }
        Ok(result)
    }
}
