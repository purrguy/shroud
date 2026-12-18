use shroud_common::{Format, MetadataEntry, Result, ShroudError, StripOutcome};

pub fn inspect(data: &[u8], format: Format) -> Result<Vec<MetadataEntry>> {
    match format {
        Format::Jpeg | Format::Png | Format::Webp | Format::Heic => {
            shroud_image::inspect(data, format)
        }
        Format::Mp4 | Format::Mov | Format::Mkv | Format::WebM => {
            shroud_video::inspect(data, format)
        }
        Format::Unknown => Err(ShroudError::Unsupported("unknown format".into())),
    }
}

pub fn strip(data: &[u8], format: Format) -> Result<StripOutcome> {
    match format {
        Format::Jpeg | Format::Png | Format::Webp | Format::Heic => {
            shroud_image::strip(data, format)
        }
        Format::Mp4 | Format::Mov | Format::Mkv | Format::WebM => shroud_video::strip(data, format),
        Format::Unknown => Err(ShroudError::Unsupported("unknown format".into())),
    }
}

pub fn structural_check(data: &[u8], format: Format) -> Result<()> {
    match format {
        Format::Jpeg | Format::Png | Format::Webp | Format::Heic => {
            shroud_image::structural_check(data, format)
        }
        Format::Mp4 | Format::Mov | Format::Mkv | Format::WebM => {
            shroud_video::structural_check(data, format)
        }
        Format::Unknown => Err(ShroudError::Unsupported("unknown format".into())),
    }
}

pub fn supports(format: Format) -> bool {
    format.is_known()
}
