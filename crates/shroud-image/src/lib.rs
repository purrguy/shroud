mod heic;
mod jpeg;
mod png;
mod webp;

use shroud_common::{Format, MetadataEntry, Result, ShroudError, StripOutcome};

fn ensure_image_format(format: Format) -> Result<()> {
    if format.is_image() {
        Ok(())
    } else {
        Err(ShroudError::Unsupported(format!(
            "not an image format: {format}"
        )))
    }
}

pub fn inspect(data: &[u8], format: Format) -> Result<Vec<MetadataEntry>> {
    ensure_image_format(format)?;
    match format {
        Format::Jpeg => jpeg::inspect(data),
        Format::Png => png::inspect(data),
        Format::Webp => webp::inspect(data),
        Format::Heic => heic::inspect(data),
        _ => unreachable!(),
    }
}

pub fn strip(data: &[u8], format: Format) -> Result<StripOutcome> {
    ensure_image_format(format)?;
    match format {
        Format::Jpeg => jpeg::strip(data),
        Format::Png => png::strip(data),
        Format::Webp => webp::strip(data),
        Format::Heic => heic::strip(data),
        _ => unreachable!(),
    }
}

pub fn extract_icc(data: &[u8], format: Format) -> Option<Vec<u8>> {
    match format {
        Format::Jpeg => jpeg::extract_icc(data),
        Format::Png => png::extract_icc(data),
        Format::Webp => webp::extract_icc(data),
        _ => None,
    }
}

pub fn extract_orientation(data: &[u8], format: Format) -> Option<u16> {
    match format {
        Format::Jpeg => jpeg::extract_orientation(data),
        Format::Png => png::extract_orientation(data),
        Format::Webp => webp::extract_orientation(data),
        _ => None,
    }
}

pub fn structural_check(data: &[u8], format: Format) -> Result<()> {
    ensure_image_format(format)?;
    match format {
        Format::Jpeg => {
            jpeg::inspect(data)?;
            Ok(())
        }
        Format::Png => {
            png::inspect(data)?;
            Ok(())
        }
        Format::Webp => {
            webp::inspect(data)?;
            Ok(())
        }
        Format::Heic => {
            heic::inspect(data)?;
            Ok(())
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_image() {
        let err = inspect(b"not an image", Format::Mp4).unwrap_err();
        assert!(matches!(err, ShroudError::Unsupported(_)));
    }
}
