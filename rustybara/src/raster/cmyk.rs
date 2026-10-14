//! Production raster output must not travel through PDFium's RGB bitmap API.
//! Ghostscript composites in CMYK and encodes once, with the output ICC embedded.
use super::RenderConfig;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub struct CmykRenderOptions {
    pub ghostscript: PathBuf,
    /// Fallback only. Embedded source profiles remain authoritative.
    pub source_rgb: PathBuf,
    pub destination_cmyk: PathBuf,
    /// ICC intent: 0 perceptual, 1 relative, 2 saturation, 3 absolute.
    /// None honors PDF object intents; Some overrides with an ICC intent 0..3.
    pub intent: Option<u8>,
    pub black_point_compensation: bool,
}

fn invalid(message: impl Into<String>) -> crate::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into()).into()
}

/// Parse UI/pipeline intent names without silently substituting a fixed intent.
pub fn parse_intent(value: &str) -> crate::Result<Option<u8>> {
    match value {
        "ObjectDefined" | "object-defined" => Ok(None),
        "Perceptual" | "perceptual" | "0" => Ok(Some(0)),
        "RelativeColorimetric" | "relative-colorimetric" | "1" => Ok(Some(1)),
        "Saturation" | "saturation" | "2" => Ok(Some(2)),
        "AbsoluteColorimetric" | "absolute-colorimetric" | "3" => Ok(Some(3)),
        _ => Err(invalid(format!("Unknown rendering intent: {value}"))),
    }
}

fn validate_cmyk_jpeg(input: &mut impl Read) -> crate::Result<()> {
    let mut soi = [0; 2];
    input.read_exact(&mut soi)?;
    if soi != [255, 216] {
        return Err(invalid("CMYK renderer produced no JPEG"));
    }
    loop {
        let mut marker = [0; 2];
        input.read_exact(&mut marker)?;
        if marker[0] != 255 || matches!(marker[1], 0xda | 0xd9) {
            return Err(invalid("CMYK JPEG is missing its frame header"));
        }
        let mut length = [0; 2];
        input.read_exact(&mut length)?;
        let length = u16::from_be_bytes(length) as usize;
        if length < 2 {
            return Err(invalid("invalid JPEG segment"));
        }
        let mut data = vec![0; length - 2];
        input.read_exact(&mut data)?;
        if matches!(marker[1],0xc0..=0xc3|0xc5..=0xc7|0xc9..=0xcb|0xcd..=0xcf) {
            if data.get(5) != Some(&4) {
                return Err(invalid(
                    "renderer emitted a non-CMYK JPEG; refusing RGB fallback",
                ));
            }
            return Ok(());
        }
    }
}

pub fn discover_cmyk_renderer() -> crate::Result<PathBuf> {
    let mut candidates = vec![
        PathBuf::from("gs"),
        PathBuf::from("gswin64c.exe"),
        PathBuf::from("/opt/homebrew/bin/gs"),
        PathBuf::from("/usr/local/bin/gs"),
    ];
    if let Some(root) = std::env::var_os("ProgramFiles") {
        if let Ok(entries) = fs::read_dir(PathBuf::from(root).join("gs")) {
            let mut installed: Vec<_> = entries
                .flatten()
                .map(|entry| entry.path().join("bin/gswin64c.exe"))
                .collect();
            installed.sort();
            installed.reverse();
            candidates.splice(0..0, installed);
        }
    }
    candidates.into_iter().find(|path| hidden_command(path).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()))
        .ok_or_else(|| invalid("Direct CMYK export requires Ghostscript (jpegcmyk). Install it or supply --ghostscript; no RGB fallback is used."))
}

fn hidden_command(path: &Path) -> Command {
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}

/// Compatibility entry point: resolve object intent without re-distilling the PDF.
pub fn convert_document_object_defined(
    document: &mut lopdf::Document,
    source: &[u8],
    destination: &[u8],
) -> crate::Result<()> {
    rustybara_icc::selective_rgb::convert_rgb_to_cmyk(document, source, destination, None)?;
    Ok(())
}

impl CmykRenderOptions {
    fn arguments(
        &self,
        input: &Path,
        output: &Path,
        page: u32,
        config: &RenderConfig,
        quality: u8,
    ) -> Vec<String> {
        let mut args = vec![
            "-dSAFER".into(),
            "-dBATCH".into(),
            "-dNOPAUSE".into(),
            "-sDEVICE=jpegcmyk".into(),
            format!("--permit-file-read={}", self.source_rgb.display()),
            format!("--permit-file-read={}", self.destination_cmyk.display()),
            format!("-r{}", config.dpi),
            format!("-dJPEGQ={quality}"),
            format!("-dFirstPage={}", page + 1),
            format!("-dLastPage={}", page + 1),
            "-dUseCropBox".into(),
            "-dOverrideICC=false".into(),
            format!("-sDefaultRGBProfile={}", self.source_rgb.display()),
            format!("-sDefaultCMYKProfile={}", self.destination_cmyk.display()),
            format!("-sOutputICCProfile={}", self.destination_cmyk.display()),
            format!("-dBlackPtComp={}", u8::from(self.black_point_compensation)),
            format!("-dShowAnnots={}", config.render_annotations),
            format!("-dShowAcroForm={}", config.render_form_data),
        ];
        if let Some(intent) = self.intent {
            args.push(format!("-dRenderIntent={intent}"));
        }
        args.extend([
            "-o".into(),
            output.to_string_lossy().into_owned(),
            input.to_string_lossy().into_owned(),
        ]);
        args
    }

    pub fn render_jpeg(
        &self,
        input: &Path,
        page: u32,
        output: &Path,
        config: &RenderConfig,
        quality: u8,
    ) -> crate::Result<()> {
        if config.dpi == 0
            || config.dpi > 4800
            || !(1..=100).contains(&quality)
            || self.intent.is_some_and(|intent| intent > 3)
            || page == u32::MAX
        {
            return Err(invalid("invalid CMYK render DPI, quality, intent, or page"));
        }
        let doc = lopdf::Document::load(input)?;
        let page_id = *doc
            .get_pages()
            .get(&(page + 1))
            .ok_or_else(|| invalid("page does not exist"))?;
        let boxes = crate::pages::PageBoxes::read(&doc, page_id)?;
        let area = boxes.crop_box.unwrap_or(boxes.media_box);
        let unit = doc
            .get_dictionary(page_id)?
            .get(b"UserUnit")
            .ok()
            .map(|v| v.as_float().unwrap_or(f32::NAN) as f64)
            .unwrap_or(1.);
        let width = (area.width * unit * config.dpi as f64 / 72.).ceil();
        let height = (area.height * unit * config.dpi as f64 / 72.).ceil();
        if !unit.is_finite()
            || unit <= 0.
            || !width.is_finite()
            || !height.is_finite()
            || width <= 0.
            || height <= 0.
            || width > 65535.
            || height > 65535.
            || width * height * 12. > 2. * 1024. * 1024. * 1024.
        {
            return Err(invalid(
                "CMYK page exceeds the 2 GiB working-memory/JPEG dimension budget; explicitly reduce DPI or page size",
            ));
        }
        drop(doc);
        for (path, signature) in [
            (&self.source_rgb, b"RGB "),
            (&self.destination_cmyk, b"CMYK"),
        ] {
            let data = fs::read(path)?;
            if data.len() < 128
                || data.get(16..20) != Some(signature)
                || data.get(36..40) != Some(b"acsp")
            {
                return Err(invalid(format!(
                    "invalid ICC profile or wrong color space: {}",
                    path.display()
                )));
            }
        }
        if output.exists() {
            return Err(invalid(format!(
                "output already exists: {}",
                output.display()
            )));
        }
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let scratch = tempfile::tempdir_in(parent)?;
        let raster = scratch.path().join("page.jpg");
        let log = scratch.path().join("renderer.log");
        let stdout = fs::File::create(&log)?;
        let mut child = hidden_command(&self.ghostscript)
            .args(self.arguments(input, &raster, page, config, quality))
            .stdout(stdout.try_clone()?)
            .stderr(stdout)
            .spawn()
            .map_err(|e| invalid(format!("cannot start CMYK renderer: {e}")))?;
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if start.elapsed() > Duration::from_secs(1200) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(invalid(
                    "CMYK page render exceeded 20 minutes; original and output unchanged",
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        if !status.success() {
            return Err(invalid(format!(
                "CMYK renderer failed: {}",
                fs::read_to_string(log)?
                    .chars()
                    .take(4000)
                    .collect::<String>()
            )));
        }
        // Preserve compressed CMYK bytes and embedded ICC. Add explicit physical
        // density without decoding/re-encoding; Ghostscript JPEGs omit JFIF DPI.
        validate_cmyk_jpeg(&mut fs::File::open(&raster)?)?;
        let mut input = fs::File::open(raster)?;
        let mut soi = [0; 2];
        input.read_exact(&mut soi)?;
        if soi != [255, 216] {
            return Err(invalid("CMYK renderer produced no JPEG"));
        }
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        let dpi = (config.dpi as u16).to_be_bytes();
        temporary.write_all(&[
            255, 216, 255, 224, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 2, 1, dpi[0], dpi[1], dpi[0],
            dpi[1], 0, 0,
        ])?;
        io::copy(&mut input, &mut temporary)?;
        temporary
            .persist_noclobber(output)
            .map_err(|e| crate::Error::Io(e.error))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn object_defined_omits_override_and_parser_rejects_unknown() {
        assert_eq!(parse_intent("ObjectDefined").unwrap(), None);
        assert!(parse_intent("typo").is_err());
        for (value, expected) in [
            ("Perceptual", 0),
            ("RelativeColorimetric", 1),
            ("Saturation", 2),
            ("AbsoluteColorimetric", 3),
        ] {
            assert_eq!(parse_intent(value).unwrap(), Some(expected));
        }
        let mut options = CmykRenderOptions {
            ghostscript: "gs".into(),
            source_rgb: "src.icc".into(),
            destination_cmyk: "dst.icc".into(),
            intent: None,
            black_point_compensation: true,
        };
        let args = options.arguments(
            Path::new("in.pdf"),
            Path::new("out.jpg"),
            0,
            &RenderConfig::default(),
            100,
        );
        assert!(!args.iter().any(|arg| arg.contains("Intent=")));
        for intent in 0..=3 {
            options.intent = Some(intent);
            assert!(
                options
                    .arguments(
                        Path::new("in.pdf"),
                        Path::new("out.jpg"),
                        0,
                        &RenderConfig::default(),
                        100
                    )
                    .contains(&format!("-dRenderIntent={intent}"))
            );
        }
    }
    #[test]
    fn rejects_rgb_and_malformed_renderer_output() {
        for components in [1, 3, 4] {
            let bytes = [255, 216, 255, 192, 0, 8, 8, 0, 1, 0, 1, components];
            assert_eq!(
                validate_cmyk_jpeg(&mut bytes.as_slice()).is_ok(),
                components == 4
            );
        }
        assert!(validate_cmyk_jpeg(&mut b"not jpeg".as_slice()).is_err());
    }
    #[test]
    fn explicit_cmyk_contract_never_uses_rgb_renderer() {
        let options = CmykRenderOptions {
            ghostscript: "gs".into(),
            source_rgb: "source.icc".into(),
            destination_cmyk: "press.icc".into(),
            intent: Some(1),
            black_point_compensation: false,
        };
        let args = options.arguments(
            Path::new("art.pdf"),
            Path::new("page.jpg"),
            1,
            &RenderConfig::default(),
            100,
        );
        for expected in [
            "-sDEVICE=jpegcmyk",
            "-dOverrideICC=false",
            "-dFirstPage=2",
            "-dLastPage=2",
            "-dJPEGQ=100",
            "-dBlackPtComp=0",
            "-sDefaultCMYKProfile=press.icc",
        ] {
            assert!(args.iter().any(|a| a == expected), "{expected}");
        }
    }
}
