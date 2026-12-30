//! Opt-in single-part iTerm2 OSC 1337 preview. Never accept file paths or
//! download requests. Only the most recent candidate is kept for each PTY.
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{io::Cursor, sync::Arc};

const BYTES: usize = 1024 * 1024;
const EDGE: u32 = 2048;

pub(super) fn candidate(params: &[&[u8]]) -> Option<Arc<[u8]>> {
    if params.iter().map(|p| p.len()).sum::<usize>() > BYTES.div_ceil(3) * 4 + 1024 {
        return None;
    }
    let raw = params.join(&b';');
    let (headers, payload) = std::str::from_utf8(&raw)
        .ok()?
        .strip_prefix("File=")?
        .split_once(':')?;
    if headers.len() > 1024 || !headers.split(';').any(|p| p == "inline=1") {
        return None;
    }
    let data = STANDARD.decode(payload).ok()?;
    if data.len() > BYTES || !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    Some(data.into())
}

// Decode on explicit request outside the terminal lock. Re-encode pixels
// without metadata, animation, URLs or arbitrary trailing content.
pub(super) fn preview(data: &[u8]) -> Option<String> {
    let mut decoder =
        png::Decoder::new_with_limits(Cursor::new(data), png::Limits { bytes: 16 * BYTES });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.width > EDGE || info.height > EDGE || info.animation_control.is_some() {
        return None;
    }
    let size = reader.output_buffer_size()?;
    if size > 16 * BYTES {
        return None;
    }
    let mut buf = vec![0; size];
    let frame = reader.next_frame(&mut buf).ok()?;
    reader.finish().ok()?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, frame.width, frame.height);
    encoder.set_color(frame.color_type);
    encoder.set_depth(frame.bit_depth);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&buf[..frame.buffer_size()]).ok()?;
    writer.finish().ok()?;
    if out.len() > 2 * BYTES {
        return None;
    }
    Some(STANDARD.encode(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opt_in_fragmented_png_and_invalid_payloads() {
        let mut bytes = vec![];
        let mut writer = png::Encoder::new(&mut bytes, 1, 1).write_header().unwrap();
        writer.write_image_data(&[42]).unwrap();
        writer.finish().unwrap();
        let osc = format!(
            "\x1b]1337;File=name=YQ==;inline=1:{}\x07",
            STANDARD.encode(&bytes)
        );
        let mut model = crate::fixture(20);
        let mut decoder = crate::shell::Decoder::default();
        decoder.push(&mut model, osc.as_bytes());
        assert!(model.shell.image.is_none());
        model.shell.images_enabled = true;
        for fragment in osc.as_bytes().chunks(3) {
            decoder.push(&mut model, fragment);
        }
        let png = model.shell.image.unwrap();
        assert!(preview(&png).is_some());
        assert!(preview(&png[..12]).is_none());
        assert!(candidate(&[b"File=inline=0:AAAA"]).is_none());
        assert!(candidate(&[b"File=inline=1:PHN2Zz4="]).is_none());
        assert!(candidate(&[&vec![b'A'; BYTES * 2]]).is_none());
    }
}
