use std::error::Error;
use std::io::{self, Cursor, Read};
use std::time::Duration;

use image::{ImageReader, Limits, RgbImage, imageops::FilterType};
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::redirect::Policy;

const MAX_BODY: u64 = 5 * 1024 * 1024;
const MAX_DIMENSION: u32 = 2048;
const ART_SIZE: u32 = 64;
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug)]
pub struct Art(RgbImage);

impl Art {
    pub(crate) fn sample(&self, x: u32, y: u32, width: u32, height: u32) -> [u8; 3] {
        self.0
            .get_pixel(
                (2 * x + 1) * ART_SIZE / (2 * width),
                (2 * y + 1) * ART_SIZE / (2 * height),
            )
            .0
    }
}

/// Fetches and decodes cover art. Call from the cover worker, never from the render loop.
pub fn fetch(url: &str) -> Result<Art, Box<dyn Error + Send + Sync>> {
    let url = Url::parse(url)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(io::Error::other("cover URL must use HTTP or HTTPS").into());
    }
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(TIMEOUT)
        .redirect(Policy::limited(3))
        .build()?;
    // The request deadline also applies to the async body behind the blocking reader.
    let response = client
        .get(url)
        .timeout(TIMEOUT)
        .send()?
        .error_for_status()?;
    if response.content_length().is_some_and(|len| len > MAX_BODY) {
        return Err(io::Error::other("cover response exceeds 5 MiB").into());
    }
    let mut bytes = Vec::new();
    response.take(MAX_BODY + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BODY {
        return Err(io::Error::other("cover response exceeds 5 MiB").into());
    }
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<Art, Box<dyn Error + Send + Sync>> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(40 * 1024 * 1024);
    reader.limits(limits);
    let thumbnail = reader
        .decode()?
        .resize_to_fill(ART_SIZE, ART_SIZE, FilterType::Triangle)
        .to_rgb8();
    Ok(Art(thumbnail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    fn png(width: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(
                &[200, 100, 50].repeat(width as usize),
                width,
                1,
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn decodes_thumbnail_and_rejects_invalid_or_oversized_input() {
        let art = decode(&png(2)).unwrap();
        assert_eq!(art.sample(25, 25, 26, 26), [200, 100, 50]);
        assert!(decode(&png(MAX_DIMENSION + 1)).is_err());
        assert!(decode(b"not an image").is_err());
    }
}
