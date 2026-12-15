//! Screen memory to the small JPEG the model sees.

use freefall_core::desktop::{Frame, Rect};
use wayland_client::protocol::{wl_output::Transform, wl_shm::Format};

pub const LONGEST_EDGE: u32 = 1280;
const QUALITY: u8 = 72;

/// 8-bit RGB.
#[derive(Clone)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub struct Raw {
    pub format: Format,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub upside_down: bool,
}

/// Positions of red, green and blue in a 32-bit pixel, and bits per colour.
fn channels(format: Format) -> Option<([u32; 3], u32)> {
    Some(match format {
        Format::Xrgb8888 | Format::Argb8888 => ([16, 8, 0], 8),
        Format::Xbgr8888 | Format::Abgr8888 => ([0, 8, 16], 8),
        Format::Xrgb2101010 | Format::Argb2101010 => ([20, 10, 0], 10),
        Format::Xbgr2101010 | Format::Abgr2101010 => ([0, 10, 20], 10),
        _ => return None,
    })
}

impl Picture {
    pub fn readable(format: Format) -> bool {
        channels(format).is_some()
    }

    pub fn black(width: usize, height: usize) -> Picture {
        Picture {
            width,
            height,
            rgb: vec![0; width * height * 3],
        }
    }

    pub fn plain(width: usize, height: usize, colour: [u8; 3]) -> Picture {
        Picture {
            width,
            height,
            rgb: colour.repeat(width * height),
        }
    }

    pub fn from_memory(raw: Raw, bytes: &[u8]) -> Option<Picture> {
        let (shift, bits) = channels(raw.format)?;
        if raw.stride < raw.width * 4 || bytes.len() < raw.stride * raw.height {
            return None;
        }
        let mut rgb = Vec::with_capacity(raw.width * raw.height * 3);
        for row in 0..raw.height {
            let row = if raw.upside_down {
                raw.height - 1 - row
            } else {
                row
            };
            let line = &bytes[row * raw.stride..][..raw.width * 4];
            for pixel in line.as_chunks::<4>().0 {
                let pixel = u32::from_le_bytes(*pixel);
                rgb.extend(shift.map(|s| (pixel >> (s + bits - 8)) as u8));
            }
        }
        Some(Picture {
            width: raw.width,
            height: raw.height,
            rgb,
        })
    }

    /// As the user sees a monitor that is mounted rotated or flipped.
    pub fn upright(self, transform: Transform) -> Picture {
        let turn = transform as u32;
        if turn == 0 {
            return self;
        }
        let (w, h) = (self.width, self.height);
        let (out_w, out_h) = if turn % 2 == 1 { (h, w) } else { (w, h) };
        let mut out = Picture::black(out_w, out_h);
        for y in 0..out_h {
            for x in 0..out_w {
                // The monitor buffer pixel that ends up at x, y.
                let x = if turn >= 4 { out_w - 1 - x } else { x };
                let (sx, sy) = match turn % 4 {
                    0 => (x, y),
                    1 => (y, h - 1 - x),
                    2 => (w - 1 - x, h - 1 - y),
                    _ => (w - 1 - y, x),
                };
                let to = if turn >= 4 { out_w - 1 - x } else { x };
                let (from, to) = ((sy * w + sx) * 3, (y * out_w + to) * 3);
                out.rgb[to..to + 3].copy_from_slice(&self.rgb[from..from + 3]);
            }
        }
        out
    }

    /// Average every source pixel that falls into a target pixel.
    pub fn scaled(&self, width: usize, height: usize) -> Picture {
        if (width, height) == (self.width, self.height) {
            return self.clone();
        }
        let span = |i: usize, from: usize, to: usize| {
            let start = i * from / to;
            start..((i + 1) * from).div_ceil(to).clamp(start + 1, from)
        };
        let columns: Vec<_> = (0..width).map(|x| span(x, self.width, width)).collect();
        let mut out = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            let rows = span(y, self.height, height);
            for column in &columns {
                let mut sum = [0u32; 3];
                for row in rows.clone() {
                    let start = row * self.width;
                    let pixels = &self.rgb[(start + column.start) * 3..(start + column.end) * 3];
                    for pixel in pixels.as_chunks::<3>().0 {
                        for (sum, value) in sum.iter_mut().zip(pixel) {
                            *sum += *value as u32;
                        }
                    }
                }
                let count = (rows.len() * column.len()) as u32;
                out.extend(sum.map(|s| ((s + count / 2) / count) as u8));
            }
        }
        Picture {
            width,
            height,
            rgb: out,
        }
    }

    pub fn paste(&mut self, other: &Picture, left: i64, top: i64) {
        for y in 0..other.height as i64 {
            let to_y = top + y;
            if to_y < 0 || to_y >= self.height as i64 {
                continue;
            }
            let from_x = (-left).clamp(0, other.width as i64);
            let to_x = left.max(0);
            let count = (other.width as i64 - from_x).min(self.width as i64 - to_x);
            if count <= 0 {
                continue;
            }
            let from = (y as usize * other.width + from_x as usize) * 3;
            let to = (to_y as usize * self.width + to_x as usize) * 3;
            let bytes = count as usize * 3;
            self.rgb[to..to + bytes].copy_from_slice(&other.rgb[from..from + bytes]);
        }
    }

    pub fn into_frame(self) -> Result<Frame, String> {
        let (w, h) = (self.width as u32, self.height as u32);
        let mut jpeg = Vec::with_capacity(self.rgb.len() / 12);
        let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, QUALITY);
        encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
        encoder
            .encode(&self.rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| e.to_string())?;
        Ok(Frame { jpeg, size: [w, h] })
    }
}

/// The size a picture of this many pixels is sent at.
pub fn sent_size(width: f64, height: f64) -> (usize, usize) {
    let shrink = (LONGEST_EDGE as f64 / width.max(height)).min(1.0);
    (
        ((width * shrink).round() as usize).max(1),
        ((height * shrink).round() as usize).max(1),
    )
}

/// Several windows' pictures in their places, black between them. `parts`
/// topmost first.
pub fn compose(parts: &[(Rect, Picture)], region: Rect) -> Picture {
    let density = parts
        .iter()
        .map(|(r, p)| p.width as f64 / r.w)
        .fold(1.0, f64::max);
    let (width, height) = sent_size(region.w * density, region.h * density);
    let scale = (width as f64 / region.w, height as f64 / region.h);
    let mut whole = Picture::black(width, height);
    for (rect, picture) in parts.iter().rev() {
        let w = ((rect.w * scale.0).round() as usize).max(1);
        let h = ((rect.h * scale.1).round() as usize).max(1);
        let left = ((rect.x - region.x) * scale.0).round() as i64;
        let top = ((rect.y - region.y) * scale.1).round() as i64;
        whole.paste(&picture.scaled(w, h), left, top);
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(width: usize, height: usize) -> Picture {
        let rgb = (0..width * height).flat_map(|i| [i as u8; 3]).collect();
        Picture { width, height, rgb }
    }

    fn first_channel(p: &Picture) -> Vec<u8> {
        p.rgb.iter().step_by(3).copied().collect()
    }

    #[test]
    fn reads_the_common_memory_formats() {
        let raw = |format| Raw {
            format,
            width: 1,
            height: 1,
            stride: 4,
            upside_down: false,
        };
        let read = |format, pixel: u32| {
            Picture::from_memory(raw(format), &pixel.to_le_bytes())
                .unwrap()
                .rgb
        };
        assert_eq!(read(Format::Xrgb8888, 0x00102030), [0x10, 0x20, 0x30]);
        assert_eq!(read(Format::Xbgr8888, 0x00302010), [0x10, 0x20, 0x30]);
        assert_eq!(
            read(Format::Xrgb2101010, (1023 << 20) | (512 << 10)),
            [255, 128, 0]
        );
        assert!(Picture::from_memory(raw(Format::Nv12), &[0; 4]).is_none());
        assert!(
            Picture::from_memory(
                Raw {
                    height: 2,
                    ..raw(Format::Xrgb8888)
                },
                &[0; 4]
            )
            .is_none()
        );
    }

    #[test]
    fn turns_rotated_monitors_upright() {
        let p = numbered(3, 2); // 0 1 2 / 3 4 5
        assert_eq!(
            first_channel(&p.clone().upright(Transform::_90)),
            [3, 0, 4, 1, 5, 2]
        );
        assert_eq!(
            first_channel(&p.clone().upright(Transform::_180)),
            [5, 4, 3, 2, 1, 0]
        );
        assert_eq!(
            first_channel(&p.clone().upright(Transform::_270)),
            [2, 5, 1, 4, 0, 3]
        );
        assert_eq!(
            first_channel(&p.clone().upright(Transform::Flipped)),
            [2, 1, 0, 5, 4, 3]
        );
    }

    #[test]
    fn scales_and_pastes_within_bounds() {
        assert_eq!(first_channel(&numbered(4, 2).scaled(2, 1)), [3, 5]);
        let mut p = Picture::black(3, 2);
        p.paste(
            &Picture {
                width: 2,
                height: 2,
                rgb: vec![9; 12],
            },
            -1,
            1,
        );
        p.paste(
            &Picture {
                width: 2,
                height: 2,
                rgb: vec![7; 12],
            },
            2,
            -1,
        );
        p.paste(
            &Picture {
                width: 2,
                height: 2,
                rgb: vec![7; 12],
            },
            30,
            0,
        );
        assert_eq!(first_channel(&p), [0, 0, 7, 9, 0, 0]);
        assert_eq!(sent_size(1920.0, 1080.0), (1280, 720));
        assert_eq!(sent_size(800.0, 600.0), (800, 600));
    }

    #[test]
    fn windows_keep_their_places_and_the_rest_is_black() {
        let rect = |x, w| Rect {
            x,
            y: 10.0,
            w,
            h: 2.0,
        };
        let fill = |v, width| Picture {
            width,
            height: 2,
            rgb: vec![v; width * 6],
        };
        let whole = compose(
            &[(rect(2.0, 2.0), fill(5, 2)), (rect(0.0, 3.0), fill(8, 3))],
            rect(0.0, 5.0),
        );
        assert_eq!(first_channel(&whole)[..5], [8, 8, 5, 5, 0]);
        let frame = whole.into_frame().unwrap();
        assert_eq!((frame.size, &frame.jpeg[..2]), ([5, 2], &[0xff, 0xd8][..]));
    }
}
