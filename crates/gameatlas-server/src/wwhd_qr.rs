//! The in-game QR of The Wind Waker HD: the *Phone Map QR* mod (`collectors/wwhd-phone-map-qr/`) shows, in the
//! Start menu, the picture `url.txt` names in its Data folder. GameAtlas writes both at start, so the QR opens
//! this server's address.

use anyhow::{Context, Result};
use std::path::Path;

/// A black-on-white PNG of a QR code for `text`: `scale` pixels per module, `border` modules of margin.
pub fn qr_png(text: &str, scale: u32, border: u32) -> Result<Vec<u8>> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M)?;
    let n = code.width() as u32;
    let side = (n + 2 * border) * scale;
    let colors = code.to_colors();
    let mut pixels = Vec::with_capacity((side * side) as usize);
    for y in 0..side {
        for x in 0..side {
            let (mx, my) = ((x / scale).wrapping_sub(border), (y / scale).wrapping_sub(border));
            let dark = mx < n && my < n && colors[(my * n + mx) as usize] == qrcode::Color::Dark;
            pixels.push(if dark { 0 } else { 255 });
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, side, side);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header()?;
    w.write_image_data(&pixels)?;
    w.finish()?;
    Ok(out)
}

/// Write `qr-<hash>.png` and `url.txt` (`<png name>\n<url>\n`) into the mod's Data folder; older QR pictures
/// there are removed. Returns the picture's name.
pub fn publish(url: &str, mod_data: &Path) -> Result<String> {
    // FNV-1a: a new address gives a new file name, which is what makes the mod load it again.
    let hash = url.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    let name = format!("qr-{hash:08x}.png");
    std::fs::create_dir_all(mod_data).with_context(|| format!("creating {}", mod_data.display()))?;
    for e in std::fs::read_dir(mod_data)?.flatten() {
        let f = e.file_name().to_string_lossy().into_owned();
        if f.starts_with("qr-") && f.ends_with(".png") && f != name {
            std::fs::remove_file(e.path())?;
        }
    }
    std::fs::write(mod_data.join(&name), qr_png(url, 8, 4)?)?;
    let tmp = mod_data.join("url.txt.tmp");
    std::fs::write(&tmp, format!("{name}\n{url}\n"))?;
    std::fs::rename(&tmp, mod_data.join("url.txt"))?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_the_qr_for_the_mod() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("qr-old.png"), b"x").unwrap();
        std::fs::write(dir.path().join("live.bin"), b"keep").unwrap();
        let name = publish("http://192.168.8.23:8791/", dir.path()).unwrap();
        let txt = std::fs::read_to_string(dir.path().join("url.txt")).unwrap();
        assert_eq!(txt, format!("{name}\nhttp://192.168.8.23:8791/\n"));
        let png = std::fs::read(dir.path().join(&name)).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        assert!(!dir.path().join("qr-old.png").exists());
        assert!(dir.path().join("live.bin").exists());
        // The same address keeps the same name.
        assert_eq!(publish("http://192.168.8.23:8791/", dir.path()).unwrap(), name);
    }
}
