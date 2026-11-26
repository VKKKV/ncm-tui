use std::collections::{HashSet, VecDeque};
use std::error::Error;
use std::io::{self, Cursor, Read};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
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
const CACHE_CAPACITY: usize = 64;
const WORKERS: usize = 2;
const MAX_QUEUED: usize = 16;

struct CoverJob {
    url: String,
    priority: bool,
}

struct CoverState {
    cache: VecDeque<(String, Arc<Art>)>,
    pending: HashSet<String>,
    jobs: VecDeque<CoverJob>,
    closed: bool,
}

struct Shared {
    state: Mutex<CoverState>,
    cvar: Condvar,
}

pub struct CoverHub {
    shared: Arc<Shared>,
    recv: mpsc::Receiver<(String, bool)>,
    workers: Vec<thread::JoinHandle<()>>,
}

impl CoverHub {
    pub fn new() -> io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(CoverState {
                cache: VecDeque::new(),
                pending: HashSet::new(),
                jobs: VecDeque::new(),
                closed: false,
            }),
            cvar: Condvar::new(),
        });
        let (tx, recv) = mpsc::channel();
        let mut workers = Vec::with_capacity(WORKERS);
        for index in 0..WORKERS {
            let shared = Arc::clone(&shared);
            let tx = tx.clone();
            let handle = thread::Builder::new()
                .name(format!("cover-{index}"))
                .spawn(move || {
                    loop {
                        let url = {
                            let Ok(mut state) = shared.state.lock() else {
                                break;
                            };
                            while state.jobs.is_empty() && !state.closed {
                                state = match shared.cvar.wait(state) {
                                    Ok(guard) => guard,
                                    Err(_) => return,
                                };
                            }
                            if state.closed {
                                break;
                            }
                            let Some(job) = state.jobs.pop_front() else {
                                continue;
                            };
                            job.url
                        };
                        let art = fetch(&url).ok().map(Arc::new);
                        let ok = art.is_some();
                        {
                            let Ok(mut state) = shared.state.lock() else {
                                break;
                            };
                            state.pending.remove(&url);
                            if let Some(art) = art {
                                if let Some(pos) =
                                    state.cache.iter().position(|(key, _)| key == &url)
                                {
                                    state.cache.remove(pos);
                                }
                                state.cache.push_front((url.clone(), art));
                                state.cache.truncate(CACHE_CAPACITY);
                            }
                        }
                        if tx.send((url, ok)).is_err() {
                            break;
                        }
                    }
                })?;
            workers.push(handle);
        }
        Ok(Self {
            shared,
            recv,
            workers,
        })
    }

    pub fn get(&self, url: &str) -> Option<Arc<Art>> {
        let mut state = self.shared.state.lock().ok()?;
        let pos = state.cache.iter().position(|(key, _)| key == url)?;
        let entry = state.cache.remove(pos)?;
        let art = Arc::clone(&entry.1);
        state.cache.push_front(entry);
        Some(art)
    }

    pub fn request(&self, url: &str, priority: bool) -> Option<Arc<Art>> {
        let mut state = self.shared.state.lock().ok()?;
        if let Some(pos) = state.cache.iter().position(|(key, _)| key == url) {
            let entry = state.cache.remove(pos)?;
            let art = Arc::clone(&entry.1);
            state.cache.push_front(entry);
            return Some(art);
        }
        if state.pending.contains(url) {
            if priority
                && let Some(pos) = state
                    .jobs
                    .iter()
                    .position(|job| job.url == url && !job.priority)
            {
                state.jobs.remove(pos);
                state.jobs.push_front(CoverJob {
                    url: url.to_owned(),
                    priority: true,
                });
            }
            return None;
        }
        if !priority && state.jobs.len() >= MAX_QUEUED {
            return None;
        }
        state.pending.insert(url.to_owned());
        let job = CoverJob {
            url: url.to_owned(),
            priority,
        };
        if priority {
            state.jobs.push_front(job);
        } else {
            state.jobs.push_back(job);
        }
        self.shared.cvar.notify_one();
        None
    }

    pub fn poll(&self) -> Vec<(String, bool)> {
        let mut done = Vec::new();
        while let Ok(item) = self.recv.try_recv() {
            done.push(item);
        }
        done
    }
}

impl Drop for CoverHub {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.closed = true;
            state.jobs.clear();
            self.shared.cvar.notify_all();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

pub struct Art {
    image: DynamicImage,
    thumbnail: RgbImage,
    rendered: Mutex<Vec<Rendered>>,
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
        let pos = rendered
            .iter()
            .position(|state| state.width == area.width && state.height == area.height);
        let index = if let Some(pos) = pos {
            pos
        } else {
            let Ok(protocol) = picker.new_protocol(self.image.clone(), area, Resize::Fit(None))
            else {
                return false;
            };
            rendered.insert(
                0,
                Rendered {
                    width: area.width,
                    height: area.height,
                    protocol,
                },
            );
            rendered.truncate(4);
            0
        };
        let Some(state) = rendered.get(index) else {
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
        rendered: Mutex::new(Vec::new()),
    })
}
