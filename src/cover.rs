use std::error::Error;
use std::io::{self, Cursor, Read};
use std::sync::Mutex;
use std::time::Duration;

use image::{DynamicImage, ImageReader, Limits, RgbImage, imageops::FilterType};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui_image::{Image, Resize, picker::Picker, protocol::Protocol};
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::redirect::Policy;

const MAX_BODY: u64 = 8 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;
const ART_IMAGE: u32 = 512;
const ART_SIZE: u32 = 64;
const TIMEOUT: Duration = Duration::from_secs(8);

pub struct Art {
    image: DynamicImage,
    thumbnail: RgbImage,
    rendered: Mutex<Option<Rendered>>,
}

struct Rendered {
    width: u16,
    height: u16,
    protocol: Protocol,
}

impl Art {
    pub(crate) fn sample(&self, x: u32, y: u32, width: u32, height: u32) -> [u8; 3] {
        self.thumbnail
            .get_pixel(
                (2 * x + 1) * ART_SIZE / (2 * width),
                (2 * y + 1) * ART_SIZE / (2 * height),
            )
            .0
    }

    pub(crate) fn render(&self, frame: &mut Frame, area: Rect, picker: Option<&Picker>) -> bool {
        let Some(picker) = picker else {
            return false;
        };
        if !matches!(
            picker.protocol_type(),
            ratatui_image::picker::ProtocolType::Kitty
                | ratatui_image::picker::ProtocolType::Sixel
                | ratatui_image::picker::ProtocolType::Iterm2
        ) {
            return false;
        }
        if area.width < 2 || area.height < 2 {
            return false;
        }
        let Ok(mut rendered) = self.rendered.lock() else {
            return false;
        };
        if rendered
            .as_ref()
            .is_none_or(|state| state.width != area.width || state.height != area.height)
        {
            let Ok(protocol) = picker.new_protocol(self.image.clone(), area, Resize::Fit(None))
            else {
                return false;
            };
            *rendered = Some(Rendered {
                width: area.width,
                height: area.height,
                protocol,
            });
        }
        let Some(state) = rendered.as_ref() else {
            return false;
        };
        let size = state.protocol.area();
        let width = size.width.min(area.width);
        let height = size.height.min(area.height);
        frame.render_widget(
            Image::new(&state.protocol),
            Rect::new(
                area.x + area.width.saturating_sub(width) / 2,
                area.y + area.height.saturating_sub(height) / 2,
                width,
                height,
            ),
        );
        true
    }
}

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

    let response = client
        .get(url)
        .timeout(TIMEOUT)
        .send()?
        .error_for_status()?;
    if response.content_length().is_some_and(|len| len > MAX_BODY) {
        return Err(io::Error::other("cover response exceeds 8 MiB").into());
    }
    let mut bytes = Vec::new();
    response.take(MAX_BODY + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BODY {
        return Err(io::Error::other("cover response exceeds 8 MiB").into());
    }
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<Art, Box<dyn Error + Send + Sync>> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let mut image = reader.decode()?;
    let (width, height) = (image.width(), image.height());
    if width != height {
        let side = width.min(height);
        image = image.crop_imm((width - side) / 2, (height - side) / 2, side, side);
    }
    let image = image.resize_to_fill(ART_IMAGE, ART_IMAGE, FilterType::Lanczos3);
    let thumbnail = image
        .resize_to_fill(ART_SIZE, ART_SIZE, FilterType::Triangle)
        .to_rgb8();
    Ok(Art {
        image,
        thumbnail,
        rendered: Mutex::new(None),
    })
}
