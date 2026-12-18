mod mkv;
mod mp4;

use shroud_common::{Format, MetadataEntry, Result, ShroudError, StripOutcome};

fn ensure_video_format(format: Format) -> Result<()> {
    if format.is_video() {
        Ok(())
    } else {
        Err(ShroudError::Unsupported(format!(
            "not a video format: {format}"
        )))
    }
}

pub fn inspect(data: &[u8], format: Format) -> Result<Vec<MetadataEntry>> {
    ensure_video_format(format)?;
    match format {
        Format::Mp4 | Format::Mov => mp4::inspect(data),
        Format::Mkv | Format::WebM => mkv::inspect(data),
        _ => unreachable!(),
    }
}

pub fn strip(data: &[u8], format: Format) -> Result<StripOutcome> {
    ensure_video_format(format)?;
    match format {
        Format::Mp4 | Format::Mov => mp4::strip(data),
        Format::Mkv | Format::WebM => mkv::strip(data),
        _ => unreachable!(),
    }
}

pub fn structural_check(data: &[u8], format: Format) -> Result<()> {
    ensure_video_format(format)?;
    match format {
        Format::Mp4 | Format::Mov => {
            mp4::inspect(data)?;
            Ok(())
        }
        Format::Mkv | Format::WebM => {
            mkv::inspect(data)?;
            Ok(())
        }
        _ => unreachable!(),
    }
}
