//! Everything that talks to FFmpeg.
use crate::steady::{self, Grey, Move};
use pmm_common::process::{Job, JobError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{atomic::{AtomicBool, AtomicU32, Ordering}, Mutex},
    thread,
    time::{Duration, Instant},
};

/// What the page shows when something does not work.
#[derive(Debug, Serialize)]
pub struct Failure {
    pub error: String,
    pub cancelled: bool,
}

impl Failure {
    pub fn new(text: &str) -> Self {
        Self { error: text.into(), cancelled: false }
    }
}

impl From<JobError> for Failure {
    fn from(e: JobError) -> Self {
        match e {
            JobError::Busy => Self::new("Something is already running."),
            JobError::Cancelled => Self { error: "Cancelled".into(), cancelled: true },
            JobError::Start(_) => Self::new("The converter could not start. Install MMBasicStudio again."),
            JobError::Failed(stderr) => Self::new(friendly(&stderr)),
        }
    }
}

fn friendly(stderr: &str) -> &'static str {
    let has = |text: &str| stderr.contains(text);
    if has("No space left") {
        "The disk is full."
    } else if has("Permission denied") {
        "MMBasicStudio may not read this file or save in this folder."
    } else if has("No such file") {
        "The file was deleted or moved."
    } else {
        "This file could not be converted. It may be damaged."
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Mp4,
    /// MP4 with H.265, which needs about half the size.
    Hevc,
    Mkv,
    Webm,
    Mov,
    Avi,
    Wmv,
    Gif,
    Mp3,
    M4a,
    Aac,
    Ogg,
    Opus,
    Wma,
    Wav,
    Flac,
}
use Format::*;

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Mp4 | Hevc => "mp4",
            Mkv => "mkv",
            Webm => "webm",
            Mov => "mov",
            Avi => "avi",
            Wmv => "wmv",
            Gif => "gif",
            Aac => "aac",
            Ogg => "ogg",
            Opus => "opus",
            Wma => "wma",
            Mp3 => "mp3",
            M4a => "m4a",
            Wav => "wav",
            Flac => "flac",
        }
    }
    fn is_video(self) -> bool {
        matches!(self, Mp4 | Hevc | Mkv | Webm | Mov | Avi | Wmv | Gif)
    }
    /// WAV and FLAC keep the sound exactly, so their size cannot be chosen.
    fn is_exact(self) -> bool {
        matches!(self, Wav | Flac)
    }
    /// The subtitles that a player can show or hide in this format.
    fn words(self) -> Option<&'static str> {
        match self {
            Mp4 | Hevc | Mov => Some("mov_text"),
            Webm => Some("webvtt"),
            Mkv => Some("srt"),
            _ => None,
        }
    }
    /// How many bits the picture needs, compared with H.264.
    fn hunger(self) -> f64 {
        match self {
            Hevc => 0.55,
            Avi => 1.6,
            Wmv => 2.0,
            _ => 1.0,
        }
    }
    /// What a graphics card can encode for this format.
    fn on_card(self) -> Option<&'static str> {
        match self {
            Mp4 | Mkv | Mov => Some("h264"),
            Hevc => Some("hevc"),
            _ => None,
        }
    }
    /// Whether a video format can take this as it is, and play everywhere.
    fn holds_picture(self, v: &Stream) -> bool {
        match self {
            Mp4 | Mov => v.codec == "h264" && matches!(v.pixels.as_str(), "yuv420p" | "yuvj420p"),
            Hevc => v.codec == "hevc" && matches!(v.pixels.as_str(), "yuv420p" | "yuvj420p" | "yuv420p10le"),
            Webm => matches!(v.codec.as_str(), "vp8" | "vp9" | "av1"),
            Avi => v.codec == "mpeg4" && v.pixels == "yuv420p",
            Wmv => matches!(v.codec.as_str(), "wmv1" | "wmv2" | "wmv3" | "vc1"),
            Gif => false,
            _ => true,
        }
    }
    fn holds_sound(self, a: &Stream) -> bool {
        match self {
            Mp4 | Hevc => matches!(a.codec.as_str(), "aac" | "mp3"),
            Mov => a.codec == "aac",
            Webm => matches!(a.codec.as_str(), "opus" | "vorbis"),
            Avi => matches!(a.codec.as_str(), "mp3" | "ac3"),
            Wmv => matches!(a.codec.as_str(), "wmav1" | "wmav2" | "wmapro"),
            _ => true,
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Progress {
    /// None when the file does not say how long it is.
    percent: Option<f64>,
    eta: Option<f64>,
    /// The first result was too large, so this is another try.
    again: bool,
}

#[derive(Clone, Default)]
struct Stream {
    index: u64,
    kind: String,
    codec: String,
    pixels: String,
    width: f64,
    height: f64,
    fps: f64,
    bitrate: f64,
    channels: u64,
    bits: u64,
    transfer: String,
    /// What its colours mean, as ffmpeg calls it: matrix, primaries and transfer.
    meaning: [String; 3],
    cover: bool,
    /// How wide one dot is compared to its height. Not 1 in some old videos.
    dot: f64,
    /// Saved lying down, with a note to turn it, as phones do.
    turned: bool,
    sample_rate: u64,
    language: String,
    title: String,
    /// Everything that must be the same before two files can be joined without encoding.
    kin: String,
}

impl Stream {
    /// The size as it is seen.
    fn seen(&self) -> (f64, f64) {
        let (w, h) = (self.width * self.dot, self.height);
        if self.turned { (h, w) } else { (w, h) }
    }
}

#[derive(Clone)]
struct Media {
    duration: f64,
    /// Some files, such as TV recordings, do not start counting at 0.
    start: f64,
    bitrate: f64,
    streams: Vec<Stream>,
    /// Changes to make to it.
    fix: Fix,
    /// Filters for every sound track.
    sound_filter: Option<String>,
    /// A filter that draws subtitles into the picture.
    burn: Option<String>,
    /// Whether the second file that ffmpeg reads has subtitles to add.
    more_words: bool,
}

/// Stands for a space inside a filter, because `plan` splits its commands at spaces.
const SPACE: char = '\u{1f}';

/// The numbers of the picture and the sound that come out of a `Source`'s filters.
const MADE_PICTURE: u64 = 1000;
const MADE_SOUND: u64 = 1001;

impl Media {
    fn has_video(&self) -> bool {
        self.video().is_some()
    }
    fn video(&self) -> Option<&Stream> {
        self.streams.iter().find(|s| s.kind == "video" && !s.cover)
    }
    fn sound(&self) -> Option<&Stream> {
        self.streams.iter().find(|s| s.kind == "audio")
    }
}

/// ffprobe writes some numbers as text.
fn number(v: &Value) -> f64 {
    v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0.0)
}

fn parse(json: &str) -> Media {
    let all: Value = serde_json::from_str(json).unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let streams = all["streams"].as_array().into_iter().flatten().map(|s| {
        let fps = s["avg_frame_rate"].as_str().and_then(|r| r.split_once('/'));
        let fps = fps.and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?));
        let dot = s["sample_aspect_ratio"].as_str().and_then(|r| r.split_once(':'));
        let dot = dot.and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?));
        let turn = s["side_data_list"].as_array().into_iter().flatten().map(|d| number(&d["rotation"])).find(|r| *r != 0.0).unwrap_or(0.0);
        let same = ["index", "codec_name", "profile", "width", "height", "pix_fmt", "sample_aspect_ratio", "color_transfer", "sample_rate", "channels", "extradata_hash"];
        Stream {
            dot: dot.filter(|d| d.is_finite() && *d > 0.0).unwrap_or(1.0),
            turned: (turn.abs() / 90.0).round() % 2.0 == 1.0,
            sample_rate: number(&s["sample_rate"]) as u64,
            language: Some(text(&s["tags"]["language"])).filter(|l| l != "und").unwrap_or_default(),
            title: text(&s["tags"]["title"]),
            kin: same.iter().map(|k| s[*k].to_string()).collect::<Vec<_>>().join(" ") + &turn.to_string(),
            index: number(&s["index"]) as u64,
            kind: text(&s["codec_type"]),
            codec: text(&s["codec_name"]),
            pixels: text(&s["pix_fmt"]),
            width: number(&s["width"]),
            height: number(&s["height"]),
            fps: fps.filter(|f| f.is_finite() && *f > 0.0).unwrap_or(30.0),
            bitrate: number(&s["bit_rate"]),
            channels: number(&s["channels"]) as u64,
            bits: number(&s["bits_per_raw_sample"]).max(number(&s["bits_per_sample"])) as u64,
            transfer: text(&s["color_transfer"]),
            meaning: ["color_space", "color_primaries", "color_transfer"].map(|k| text(&s[k])),
            cover: number(&s["disposition"]["attached_pic"]) == 1.0,
        }
    });
    Media { duration: number(&all["format"]["duration"]), start: number(&all["format"]["start_time"]), bitrate: number(&all["format"]["bit_rate"]), streams: streams.collect(), fix: Fix::default(), sound_filter: None, burn: None, more_words: false }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    High,
    Normal,
    Small,
}

/// What the user chose.
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct Wanted {
    pub format: Format,
    pub quality: Level,
    /// 1080 for 1080p. None keeps the picture's own size. For tall videos this is the width.
    pub height: Option<f64>,
    pub sound: Level,
    /// The most the new file may take, in MB.
    pub fit: Option<f64>,
}

/// The part of a file to save, in seconds.
#[derive(Deserialize, Clone, Copy, Debug, Default)]
pub struct Part {
    pub start: f64,
    pub end: f64,
}

/// A part of a movie: from where to where in which file. Without a file, the screen is black.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Piece {
    pub path: Option<PathBuf>,
    #[serde(flatten)]
    pub part: Part,
    /// Plays backwards.
    pub reverse: bool,
    /// Shows only the picture at this moment of the file, as long as the part lasts.
    pub still: Option<f64>,
    /// Takes the shaking or the noise out of the picture.
    pub steady: bool,
    pub clean: bool,
    /// From -100 to 100. 0 changes nothing.
    pub bright: f64,
    pub contrast: f64,
    pub color: f64,
    pub fade: Option<Fade>,
}

/// How a part begins.
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct Fade {
    /// Through black, instead of one picture going over into the other.
    pub black: bool,
    pub lasts: f64,
}

/// What is seen of a part of a movie at one moment, for a picture of it. These lie on each other.
#[derive(Deserialize, Clone, Debug)]
pub struct Layer {
    #[serde(flatten)]
    pub piece: Piece,
    /// Where in its file.
    pub moment: f64,
    /// 1 hides what is below it, and 0 is not seen.
    pub light: f64,
}

impl Piece {
    /// Filters for noise and colours, each with a comma after it. The page shows the colours with the
    /// same numbers, one after the other: what gets too bright or too dark in between is cut off.
    fn filters(&self, v: &Stream) -> String {
        let mut out = String::new();
        if self.clean {
            out += "scale=out_range=tv,format=yuv420p,fftdnoiz=sigma=18:overlap=0.5,";
        }
        if self.bright == 0.0 && self.contrast == 0.0 && self.color == 0.0 {
            return out;
        }
        let (bright, contrast, color) = (1.0 + self.bright / 150.0, 1.0 + self.contrast / 150.0, 1.0 + self.color / 100.0);
        let one = format!("'clip((clip(val*{bright:.4},0,255)-127.5)*{contrast:.4}+127.5,0,255)'");
        // How much of red, green and blue each of them gets.
        let light = [0.213, 0.715, 0.072];
        let mix: Vec<String> = (0..9).map(|i| {
            let (to, from) = (i / 3, i % 3);
            let share = light[from] * (1.0 - color) + if to == from { color } else { 0.0 };
            format!("{}{}={share:.4}", ["r", "g", "b"][to], ["r", "g", "b"][from])
        }).collect();
        // Back with the meaning it came with.
        let (said, matrix) = (if colours(v).is_empty() { v.meaning[0].as_str() } else { "bt709" }, matrix(v));
        let said = if said.is_empty() { "unknown" } else { said };
        out + &format!("scale=in_color_matrix={matrix},format=gbrp,lutrgb=r={one}:g={one}:b={one},colorchannelmixer={},scale=out_color_matrix={matrix}:out_range=tv,format=yuv420p,setparams=colorspace={said}:range=tv,", mix.join(":"))
    }
}

/// What `join` does to a part besides putting it in its place.
#[derive(Default)]
struct Touch {
    /// Filters for the picture as it is in the file, and once it has its size, each with a comma after it.
    first: String,
    then: String,
    fade: Option<Fade>,
    /// How much longer its file goes on, for going over into the next part.
    tail: f64,
}

/// Something on top of a movie: a small video, a picture, or a text that the page made a picture of.
#[derive(Deserialize, Clone, Debug)]
pub struct Top {
    pub path: Option<PathBuf>,
    /// A picture as PNG, instead of a file.
    #[serde(default)]
    pub png: Vec<u8>,
    /// When it is seen in the movie, in seconds.
    pub from: f64,
    pub to: f64,
    /// Where it is, as parts of the movie's width and height.
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    /// For a video: where in its file it begins, and whether it is heard.
    pub start: Option<f64>,
    #[serde(default)]
    pub sound: bool,
}

/// A sound that is added to a movie.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub path: PathBuf,
    /// When it is heard in the movie, in seconds.
    pub from: f64,
    pub to: f64,
    /// Where in its file it begins.
    pub start: f64,
    /// 1 is as loud as it is.
    pub volume: f64,
    /// How many seconds it takes to get loud at the start, and quiet at the end.
    pub fade_in: f64,
    pub fade_out: f64,
}

/// A part of the picture, from 0 to 1.
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct Crop {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// What to change in the picture, in this order, and how fast to play.
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct Fix {
    /// Quarter turns to the right.
    pub turns: u8,
    /// Swaps left and right.
    pub mirror: bool,
    /// Swaps top and bottom.
    pub flip: bool,
    pub crop: Option<Crop>,
    /// 2 plays twice as fast.
    pub speed: f64,
}

impl Default for Fix {
    fn default() -> Self {
        Self { turns: 0, mirror: false, flip: false, crop: None, speed: 1.0 }
    }
}

impl Fix {
    fn picture_stays(&self) -> bool {
        self.turns % 4 == 0 && !self.mirror && !self.flip && self.crop.is_none() && self.speed == 1.0
    }

    /// Filters for the picture, each with a comma after it.
    fn picture(&self, fps: f64) -> String {
        let mut out = String::new();
        out += match self.turns % 4 {
            1 => "transpose=1,",
            2 => "hflip,vflip,",
            3 => "transpose=2,",
            _ => "",
        };
        if self.mirror {
            out += "hflip,";
        }
        if self.flip {
            out += "vflip,";
        }
        if let Some(Crop { x, y, w, h }) = self.crop {
            out += &format!("crop=trunc(iw*{w:.5}/2)*2:trunc(ih*{h:.5}/2)*2:iw*{x:.5}:ih*{y:.5},");
        }
        if self.speed != 1.0 {
            out += &format!("setpts=PTS/{},", self.speed);
        }
        if self.speed > 1.0 {
            // Otherwise twice as fast would also mean twice as many pictures a second.
            out += &format!("fps={},", rate(fps));
        }
        out
    }

    /// Filters for the sound. The voice keeps its pitch. Large changes sound better in steps.
    fn sound(&self) -> Option<String> {
        let mut left = self.speed;
        let mut steps = vec![];
        while !(0.5..=2.0).contains(&left) {
            let step = if left > 2.0 { 2.0 } else { 0.5 };
            steps.push(step);
            left /= step;
        }
        if left != 1.0 {
            steps.push(left);
        }
        (!steps.is_empty()).then(|| steps.iter().map(|s| format!("atempo={s}")).collect::<Vec<_>>().join(","))
    }

    /// What the file is like after the changes, for choosing its bitrate.
    fn apply(self, mut media: Media) -> Result<Media, Failure> {
        let crop = self.crop.unwrap_or(Crop { x: 0.0, y: 0.0, w: 1.0, h: 1.0 });
        let sane = |at: f64, size: f64| at >= 0.0 && size > 0.0 && at + size <= 1.001;
        if !sane(crop.x, crop.w) || !sane(crop.y, crop.h) || !(0.1..=10.0).contains(&self.speed) {
            return Err(Failure::new("These changes cannot be made to this file."));
        }
        let more = self.speed.max(1.0) * crop.w * crop.h;
        for s in media.streams.iter_mut().filter(|s| s.kind == "video" && !s.cover) {
            let (w, h) = s.seen();
            let (w, h) = if self.turns % 2 == 1 { (h, w) } else { (w, h) };
            (s.width, s.height) = (w * crop.w, h * crop.h);
            (s.dot, s.turned) = (1.0, false);
            s.bitrate *= more;
        }
        if media.has_video() {
            media.bitrate *= more;
        }
        media.duration /= self.speed;
        media.fix = self;
        Ok(media)
    }
}

/// Another file's sound, to play along or instead.
#[derive(Deserialize, Clone, Debug)]
pub struct Music {
    pub file: PathBuf,
    /// 1 is as loud as it is.
    pub volume: f64,
    /// Starts again when it ends too early.
    pub repeat: bool,
}

/// What to change in the sound.
#[derive(Deserialize, Clone, Debug)]
pub struct Mix {
    /// Whether the file's own sound stays.
    pub keep: bool,
    pub volume: f64,
    /// Makes quiet and loud parts about equally loud.
    pub even: bool,
    pub music: Option<Music>,
}

/// Keeps sound that was made louder, or was added up, from crackling.
const LIMITER: &str = "alimiter=limit=0.95:level=0:latency=1";

impl Mix {
    /// Filters for the file's own sound.
    fn own(&self, hz: u64) -> Vec<String> {
        let mut out = vec![];
        if self.even {
            // It works at 192,000 Hz, which most formats cannot save.
            out.push(format!("loudnorm=I=-16:TP=-1.5:LRA=11,aresample={hz}"));
        }
        if self.volume != 1.0 {
            out.push(format!("volume={:.3}", self.volume));
        }
        out
    }
}

/// Subtitles in a file of their own, or a track inside the video.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Words {
    pub file: Option<PathBuf>,
    pub track: Option<u64>,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    /// As a track that the player can show or hide.
    Add,
    /// Into the picture.
    Burn,
    /// As a file of its own.
    Save,
}

/// A subtitle track inside a video.
#[derive(Serialize, Debug)]
pub struct Track {
    index: u64,
    language: String,
    title: String,
    /// Some discs have subtitles made of pictures.
    text: bool,
}

/// One thing that is said.
#[derive(Serialize, Debug, PartialEq)]
pub struct Line {
    start: f64,
    end: f64,
    text: String,
}

fn is_text(s: &Stream) -> bool {
    matches!(s.codec.as_str(), "subrip" | "ass" | "ssa" | "webvtt" | "mov_text" | "text")
}
fn is_ass(s: &Stream) -> bool {
    matches!(s.codec.as_str(), "ass" | "ssa")
}

/// "00:01:02,500" in seconds.
fn seconds(time: &str) -> Option<f64> {
    time.trim().replace(',', ".").split(':').try_fold(0.0, |sum, n| Some(sum * 60.0 + n.parse::<f64>().ok()?))
}

/// Reads an SRT file as ffmpeg writes it.
fn read_lines(srt: &[String]) -> Vec<Line> {
    let times: Vec<_> = srt.iter().enumerate().filter_map(|(i, l)| {
        let (a, b) = l.split_once(" --> ")?;
        Some((i, seconds(a)?, seconds(b)?))
    }).collect();
    times.iter().enumerate().map(|(n, &(i, start, end))| {
        // The next one begins with its number, on a line before its time.
        let to = times.get(n + 1).map_or(srt.len(), |next| next.0.saturating_sub(1).max(i + 1));
        Line { start, end, text: srt[i + 1..to].join("\n").trim().to_owned() }
    }).collect()
}

/// Old subtitle files do not say which alphabet they are in, and ffmpeg leaves out what it cannot
/// read. None when it can read all of it.
fn alphabet(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) || std::str::from_utf8(bytes).is_ok() {
        return None;
    }
    // In Arabic nearly every letter is outside the English alphabet, in French or German only a few are.
    let other = bytes.iter().filter(|b| **b >= 0x80).count();
    let english = bytes.iter().filter(|b| b.is_ascii_alphabetic()).count();
    Some(if other * 2 > english { "CP1256" } else { "CP1252" })
}

/// How ffmpeg is told to read a subtitle file.
fn words_input(file: &Path) -> Result<Vec<OsString>, Failure> {
    let kind = match file.extension().unwrap_or_default().to_string_lossy().to_lowercase().as_str() {
        "srt" => "srt",
        "vtt" => "webvtt",
        "ass" | "ssa" => "ass",
        _ => return Err(not_words()),
    };
    if !file.is_file() {
        return Err(Failure::new("The file was deleted or moved."));
    }
    if size(file) > 50e6 {
        return Err(not_words());
    }
    let bytes = fs::read(file).map_err(|_| Failure::new("MMBasicStudio may not read this file or save in this folder."))?;
    let mut input: Vec<OsString> = vec!["-f".into(), kind.into()];
    if let Some(name) = alphabet(&bytes) {
        input.extend(["-sub_charenc".into(), name.into()]);
    }
    input.extend(["-i".into(), file.into()]);
    Ok(input)
}

fn not_words() -> Failure {
    Failure::new("This is not a subtitle file, or it is damaged.")
}

/// A file name inside a filter. ffmpeg takes these apart twice.
fn in_filter(file: &Path) -> String {
    let mark = |text: &str, special: &str| text.chars().flat_map(|c| special.contains(c).then_some('\\').into_iter().chain([c])).collect::<String>();
    let name = file.to_string_lossy().replace('\\', "/");
    mark(&mark(&name, ":'"), "\\'[],;").replace(' ', &SPACE.to_string())
}

/// A file that is only needed for a while.
struct Temporary(PathBuf);
impl Temporary {
    fn new(extension: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        Self(std::env::temp_dir().join(format!("MMBasicStudio {} {}.{extension}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed))))
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// What the page needs to know before changing a file.
#[derive(Serialize, Debug)]
pub struct Details {
    duration: f64,
    video: bool,
    sound: bool,
    /// The picture's size as it is seen. 0 without a picture.
    width: f64,
    height: f64,
    subtitles: Vec<Track>,
}

/// A bitrate that looks good in H.264 for this many pixels.
fn good_bitrate(pixels: f64, fps: f64) -> f64 {
    5_000_000.0 * (pixels / 921_600.0).powf(0.75) * (fps.min(120.0) / 30.0).sqrt()
}

/// Newer codecs need less for the same picture.
fn room(codec: &str) -> f64 {
    if matches!(codec, "hevc" | "av1" | "vp9") { 2.0 } else { 1.3 }
}

/// The H.264 encoder aims at a bitrate, so it is worked out from the picture size and what the original used.
fn video_bitrate(v: &Stream, shrink: f64, whole_file: f64, quality: Level) -> f64 {
    let original = if v.bitrate > 0.0 { v.bitrate } else { whole_file };
    let room = room(&v.codec);
    let (good, most) = match quality {
        Level::High => (1.7, original * room * 1.3),
        Level::Normal => (1.0, original * room),
        Level::Small => (0.45, original * 0.6),
    };
    let good = good * good_bitrate(v.width * v.height * shrink * shrink, v.fps);
    (if original > 0.0 { good.min(most) } else { good }).max(150_000.0)
}

fn sound_bitrate(a: &Stream, sound: Level) -> f64 {
    let stereo = match sound {
        Level::High => 320_000.0,
        Level::Normal => 192_000.0,
        Level::Small => 128_000.0,
    };
    stereo * match a.channels { 1 => 0.5, 0 | 2 => 1.0, _ => 2.0 }
}

/// Without this, HDR video from phones comes out grey.
fn colours(v: &Stream) -> &'static str {
    let hdr = matches!(v.transfer.as_str(), "smpte2084" | "arib-std-b67");
    if hdr { "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv," } else { "" }
}

/// How its colours become red, green and blue, as `scale` calls it. Players take large videos that
/// do not say it as bt709.
fn matrix(v: &Stream) -> &str {
    match v.meaning[0].as_str() {
        _ if !colours(v).is_empty() => "bt709",
        said @ ("bt709" | "fcc" | "smpte240m") => said,
        "bt2020nc" | "bt2020c" => "bt2020",
        "bt470bg" | "smpte170m" => "bt601",
        _ if v.height >= 720.0 => "bt709",
        _ => "bt601",
    }
}

/// What a file with a size limit is aimed at.
#[derive(Clone, Copy)]
struct Budget {
    bytes: f64,
    /// Makes the picture smaller still, after a try that came out too large.
    shrink: f64,
}

/// For a sound encoder: its name, and what it needs to take any sound.
fn sound_encoder(format: Format, a: &Stream) -> (&'static str, Vec<String>) {
    let mut filters: Vec<String> = vec![];
    let codec = match format {
        Mp3 | Avi => "libmp3lame",
        Wma | Wmv => "wmav2",
        Ogg => "libvorbis",
        Opus | Webm => "libopus",
        _ => "aac",
    };
    match codec {
        "libopus" => filters.push("aformat=channel_layouts=7.1|5.1|stereo|mono".into()),
        "libmp3lame" | "wmav2" if a.channels > 2 => filters.push("aformat=channel_layouts=stereo".into()),
        _ => {}
    }
    match codec {
        // These only work with certain numbers of samples.
        "wmav2" if ![44_100, 48_000].contains(&a.sample_rate) => filters.push("aresample=48000".into()),
        "libvorbis" if a.sample_rate < 32_000 || a.sample_rate > 48_000 => filters.push("aresample=48000".into()),
        _ => {}
    }
    (codec, filters)
}

/// Turns the picture into the at most 256 colours of a GIF.
fn gif_colours(frames: f64, pixels: f64, quality: Level) -> String {
    let (colours, dots) = match quality {
        Level::High => (256, "sierra2_4a"),
        Level::Normal => (256, "bayer:bayer_scale=4"),
        Level::Small => (96, "bayer:bayer_scale=5"),
    };
    // Choosing the colours for all pictures together makes a smaller file, but keeps every picture in
    // memory until then. For long videos, each picture gets its own colours.
    let (each, new) = if frames * pixels * 4.0 > 1e9 { (":stats_mode=single", ":new=1") } else { ("", "") };
    format!("split[g1][g2];[g1]palettegen=max_colors={colours}{each}[g3];[g2][g3]paletteuse=dither={dots}{new}")
}

/// The part of the command that says what goes into the new file. With `copy`, whatever the new
/// format can hold is copied as it is; without it, everything is encoded again. With `budget`,
/// the bitrates are chosen so that the file takes about that many bytes. With `card`, that maker's
/// graphics card encodes the picture.
fn plan(media: &Media, wanted: &Wanted, copy: bool, budget: Option<Budget>, card: Option<&str>) -> Result<Vec<String>, Failure> {
    let format = wanted.format;
    let of = |kind: &'static str| media.streams.iter().filter(move |s| s.kind == kind && !s.cover);
    let mut args: Vec<String> = vec![];
    let mut add = |text: &str| args.extend(text.split(' ').map(|part| part.replace(SPACE, " ")));
    let video = of("video").next();
    let audio: Vec<_> = if format == Gif { vec![] } else { of("audio").collect() };
    let too_small = || Failure::new("This size is too small for this file. Choose a larger one.");
    // Bits per second for everything together, with a little kept for the file's own bookkeeping.
    let total = match budget {
        Some(_) if media.duration <= 0.0 => return Err(Failure::new("This file does not say how long it is, so its size cannot be chosen.")),
        Some(b) => Some(b.bytes * 8.0 * 0.97 / media.duration),
        None => None,
    };
    let fast = media.fix.speed != 1.0;
    let sound: Vec<_> = media.fix.sound().into_iter().chain(media.sound_filter.clone()).collect();
    let made = audio.first().is_some_and(|a| a.index == MADE_SOUND);
    let copy_sound = copy && sound.is_empty() && !made;
    // Sound that is already small enough is not made worse by encoding it once more.
    let keep_sound = |a: &Stream| copy_sound && (wanted.sound != Level::Small || (a.bitrate > 0.0 && a.bitrate <= sound_bitrate(a, wanted.sound) * 1.1));

    if !format.is_video() {
        let Some(a) = audio.first() else { return Err(Failure::new("This file has no sound.")) };
        add(&format!("-map 0:{}", a.index));
        let mut rate = sound_bitrate(a, wanted.sound);
        if matches!(format, Mp3 | Wma) {
            rate = rate.min(320_000.0);
        }
        if let Some(total) = total.filter(|_| !format.is_exact()) {
            // MP3 only knows certain bitrates.
            let steps = [320.0, 256.0, 224.0, 192.0, 160.0, 128.0, 112.0, 96.0, 80.0, 64.0, 56.0, 48.0, 40.0, 32.0];
            rate = steps.into_iter().map(|k| k * 1000.0).find(|r| *r <= rate.min(total)).ok_or_else(too_small)?;
        }
        let (codec, needs) = sound_encoder(format, a);
        let mut filters = sound;
        match (format, a.codec.as_str()) {
            (Mp3, "mp3") | (M4a | Aac, "aac") | (Ogg, "vorbis") | (Opus, "opus") | (Wma, "wmav1" | "wmav2" | "wmapro") if keep_sound(a) => add("-c:a copy"),
            (M4a, "alac") if copy_sound && wanted.sound == Level::High => add("-c:a copy"),
            (Flac, "flac") if copy_sound => add("-c:a copy"),
            (Flac, _) => {
                filters.push(FLAC_BLOCKS.into());
                add("-c:a flac");
            }
            (Wav, _) => add(if a.bits > 16 { "-c:a pcm_s24le" } else { "-c:a pcm_s16le" }),
            _ => {
                filters.extend(needs);
                add(&format!("-c:a {codec} -b:a {rate:.0}"));
            }
        }
        if !filters.is_empty() {
            add(&format!("-filter:a:0 {}", filters.join(",")));
        }
        if fast {
            add("-map_chapters -1");
        }
        let cover = media.streams.iter().find(|s| s.cover && matches!(s.codec.as_str(), "mjpeg" | "png"));
        if let (Some(c), true, true) = (cover, copy || budget.is_some(), matches!(format, Mp3 | M4a | Flac)) {
            add(&format!("-map 0:{} -c:v copy -disposition:v:0 attached_pic", c.index));
        }
        return Ok(args);
    }

    let Some(v) = video else { return Err(Failure::new("This file has no video. Choose an audio format.")) };
    let side = v.width.min(v.height).max(1.0);
    let mut shrink = wanted.height.map_or(1.0, |h| (h / side).min(1.0));

    // The sound gets what was asked for, but never more than a quarter of a limited size.
    let share = total.map(|t| t * 0.25 / audio.len().max(1) as f64);
    let rate_of = |a: &Stream| sound_bitrate(a, wanted.sound).min(share.unwrap_or(f64::MAX)).max(24_000.0);

    add(&format!("-map 0:{}", v.index));
    let keep = copy
        && media.fix.picture_stays()
        && media.burn.is_none()
        && shrink == 1.0
        && (wanted.quality != Level::Small || budget.is_some())
        && format.holds_picture(v);
    if keep {
        add("-c:v copy");
        if format == Hevc {
            add("-tag:v hvc1");
        }
    } else {
        let mut left = None;
        // Pictures a second in a GIF.
        let fps = v.fps.min(match wanted.quality { Level::High => 25.0, Level::Normal => 15.0, Level::Small => 10.0 });
        if let (Some(b), Gif) = (budget, format) {
            // A GIF has no bitrate. Its size follows from the picture's, so begin with a guess.
            let guess = v.width * v.height * shrink * shrink * fps * media.duration / 8.0;
            shrink *= (b.bytes / guess).sqrt().min(1.0) * b.shrink;
            if side * shrink < 48.0 {
                return Err(too_small());
            }
        } else if let Some(total) = total {
            let bits = total - audio.iter().map(|a| rate_of(a)).sum::<f64>();
            if bits < 60_000.0 {
                return Err(too_small());
            }
            // A smaller sharp picture is better than a large one full of blocks.
            for h in [1080.0, 720.0, 480.0, 360.0, 240.0] {
                if bits / format.hunger() < 0.2 * good_bitrate(v.width * v.height * shrink * shrink, v.fps) {
                    shrink = shrink.min(h / side);
                }
            }
            shrink *= budget.map_or(1.0, |b| b.shrink);
            left = Some(bits);
        }
        let colours = colours(v);
        // The H.265 encoder only takes sides that 8 goes into. The edge is filled up, with a note to
        // players not to show that part.
        let (w, h) = if v.turned { (v.height, v.width) } else { (v.width, v.height) };
        let [w, h] = [w, h].map(|n| ((n * shrink / 2.0 + if shrink < 1.0 { 0.5 } else { 0.01 }).floor() * 2.0).max(2.0));
        let [right, bottom] = [w, h].map(|n| (n / 8.0).ceil() * 8.0 - n);
        let card = card.zip(format.on_card());
        let filled = format == Hevc && card.is_none() && right + bottom > 0.0;
        let scale = if format == Hevc {
            format!("{w}:{h}")
        } else if shrink < 1.0 { format!("round(iw*{shrink}/2)*2:round(ih*{shrink}/2)*2") } else { "trunc(iw/2)*2:trunc(ih/2)*2".into() };
        // These cannot say that their dots are wider than high.
        let square = if v.dot != 1.0 && matches!(format, Avi | Wmv | Gif) { "scale=iw*sar:ih,setsar=1," } else { "" };
        let end = if format == Gif {
            format!("fps={},{}", rate(fps), gif_colours(fps * media.duration, v.width * v.height * shrink * shrink, wanted.quality))
        } else if filled {
            format!("pad={}:{},fillborders=right={right}:bottom={bottom}:mode=smear,format=yuv420p", w + right, h + bottom)
        } else if card.is_some() {
            "format=nv12".into()
        } else {
            "format=yuv420p".into()
        };
        add(&format!("-vf {colours}{}{square}scale={scale},{}{end}", media.fix.picture(v.fps), media.burn.as_deref().unwrap_or_default()));
        let quality = if left.is_some() { Level::High } else { wanted.quality };
        let bits = (video_bitrate(v, shrink, media.bitrate, quality) * format.hunger()).min(left.unwrap_or(f64::MAX));
        if filled {
            add(&format!("-bsf:v hevc_metadata=crop_right={right}:crop_bottom={bottom}"));
        }
        // Old formats show every picture for the same time.
        let steady = rate(v.fps);
        if let Some((maker, codec)) = card {
            add(&format!("-c:v {codec}_{maker} -b:v {bits:.0}"));
            add(if format == Hevc { "-tag:v hvc1" } else { "-profile:v high" });
            if left.is_some() {
                // Cards take more than they were given when the picture is busy.
                add(&format!("-maxrate {bits:.0} -bufsize {:.0}", bits * 2.0));
            }
        }
        match format {
            _ if card.is_some() => {}
            Hevc => add(&format!("-c:v libkvazaar -kvazaar-params preset=veryfast -b:v {bits:.0} -tag:v hvc1")),
            Avi => add(&format!("-c:v mpeg4 -tag:v XVID -bf 2 -g 240 -b:v {bits:.0} -r {steady}")),
            Wmv => add(&format!("-c:v wmv2 -g 240 -b:v {bits:.0} -r {steady}")),
            Gif => add("-c:v gif"),
            _ => {}
        }
        if format == Webm {
            add("-c:v libvpx-vp9 -deadline good -cpu-used 4 -row-mt 1");
            match quality {
                _ if left.is_some() => add(&format!("-b:v {bits:.0}")),
                Level::High => add("-crf 24 -b:v 0"),
                Level::Normal => add("-crf 32 -b:v 0"),
                Level::Small => add("-crf 40 -b:v 0"),
            }
        } else if card.is_none() && matches!(format, Mp4 | Mkv | Mov) {
            add(&format!("-c:v libopenh264 -profile:v high -b:v {bits:.0}"));
        }
    }

    for (i, a) in audio.iter().enumerate() {
        add(&format!("-map 0:{}", a.index));
        let rate = rate_of(a);
        if format.holds_sound(a) && keep_sound(a) {
            add(&format!("-c:a:{i} copy"));
            continue;
        }
        let (codec, needs) = sound_encoder(format, a);
        let rate = if matches!(format, Avi | Wmv) { rate.min(320_000.0) } else { rate };
        add(&format!("-c:a:{i} {codec} -b:a:{i} {rate:.0}"));
        let filters: Vec<_> = sound.iter().cloned().chain(needs).collect();
        if !filters.is_empty() {
            add(&format!("-filter:a:{i} {}", filters.join(",")));
        }
    }
    if matches!(format, Mp4 | Hevc | Mov) {
        add("-movflags +faststart");
    }
    if fast {
        // Subtitles and chapters would come at the wrong time.
        add("-map_chapters -1");
        return Ok(args);
    }

    // Subtitles made of pictures only fit in MKV.
    let mut count = 0;
    let Some(kind) = format.words() else { return Ok(args) };
    if media.more_words {
        let codec = if format == Mkv { "copy" } else { kind };
        // Subtitles for a longer film would make this one longer.
        add(&format!("-map 1:0 -c:s:0 {codec} -disposition:s:0 default -t {:.3}", media.duration));
        count = 1;
    }
    for s in of("subtitle") {
        let text = is_text(s);
        let codec = match format {
            Mkv if s.codec == "mov_text" => "srt",
            Mkv if copy => "copy",
            _ if text => kind,
            _ => continue,
        };
        add(&format!("-map 0:{} -c:s:{count} {codec}", s.index));
        if media.more_words {
            // The added ones are shown first.
            add(&format!("-disposition:s:{count} 0"));
        }
        count += 1;
    }
    Ok(args)
}

/// Everything worth keeping, copied into a file of the same kind.
fn copy_plan(media: &Media, extension: &str) -> Vec<String> {
    let video = media.has_video();
    let mut args: Vec<String> = vec![];
    for s in &media.streams {
        let wanted = match s.kind.as_str() {
            "video" if s.cover => !video && matches!(extension, "mp3" | "m4a" | "m4b" | "flac"),
            "video" | "audio" | "subtitle" => true,
            // Fonts for the subtitles.
            "attachment" => extension == "mkv",
            _ => false,
        };
        if wanted {
            args.extend(["-map".into(), format!("0:{}", s.index)]);
        }
    }
    args.extend(["-c", "copy"].map(Into::into));
    if video {
        // Some kinds of files can only be entered well before the right place. This leaves that part out.
        args.extend(["-copypriorss", "0"].map(Into::into));
    }
    if extension == "flac" {
        // A copied FLAC would still claim the old length. Encoding FLAC again loses nothing.
        args.extend(["-c:a", "flac", "-filter:a", FLAC_BLOCKS].map(Into::into));
    }
    if matches!(extension, "mp4" | "m4v" | "mov" | "m4a" | "m4b") {
        args.extend(["-movflags", "+faststart"].map(Into::into));
    }
    args
}

/// What ffmpeg reads.
struct Source {
    /// The files, with what comes before each.
    input: Vec<OsString>,
    bytes: f64,
    media: Media,
    can_copy: bool,
    /// How much to leave out at the start.
    skip: Option<f64>,
    /// Filters that make one picture [v] or one sound [a] out of several files.
    graph: Option<String>,
    /// Several files one after another.
    joined: bool,
}

impl Source {
    /// `plan` writes its commands for a single file. This lets them take the joined picture and sound instead.
    fn feed(&self, args: Vec<String>) -> Vec<String> {
        let Some(graph) = &self.graph else { return args };
        let mut graph = graph.clone();
        let mut out: Vec<String> = vec![];
        let mut args = args.into_iter();
        // Whether the last -map took something the filters made.
        let mut now = None;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-map" => {
                    let from = args.next().unwrap_or_default();
                    now = [(MADE_PICTURE, 'v'), (MADE_SOUND, 'a')].into_iter().find(|(n, _)| from == format!("0:{n}")).map(|(_, name)| name);
                    out.extend(["-map".into(), now.map_or(from, |name| format!("[{name}]"))]);
                }
                "-vf" | "-filter:a:0" if now.is_some() => {
                    let now = now.unwrap_or_default();
                    graph += &format!(";[{now}]{}[{now}2]", args.next().unwrap_or_default());
                    let label = format!("[{now}]");
                    out.iter_mut().filter(|o| **o == label).for_each(|o| *o = format!("[{now}2]"));
                }
                _ => out.push(arg),
            }
        }
        // A GIF leaves the sound out.
        for (n, name) in [(MADE_PICTURE, 'v'), (MADE_SOUND, 'a')] {
            let used = out.iter().any(|o| *o == format!("[{name}]") || *o == format!("[{name}2]"));
            if !used && self.media.streams.iter().any(|s| s.index == n) {
                graph += &format!(";[{name}]{}", if name == 'v' { "nullsink" } else { "anullsink" });
            }
        }
        let mut first = vec!["-filter_complex".into(), graph];
        if self.joined {
            // The first file's title and chapters are not those of the whole.
            first.extend(["-map_metadata", "-1", "-map_chapters", "-1"].map(Into::into));
        }
        [first, out].concat()
    }
}

/// Pictures a second, as ffmpeg wants it.
fn rate(fps: f64) -> String {
    let whole = fps.round();
    // 29.97 and its family are written as a fraction, so that long videos stay in time.
    if (fps - whole * 1000.0 / 1001.0).abs() < 0.005 {
        format!("{}/1001", whole * 1000.0)
    } else if whole >= 20.0 {
        whole.to_string()
    } else {
        format!("{fps:.3}")
    }
}

/// ffmpeg makes sound with one channel quieter when it turns it into stereo. This does not.
fn widen(a: &Stream) -> &'static str {
    if a.channels == 1 { "pan=stereo|c0=c0|c1=c0," } else { "" }
}

/// Plays several files one after another, as if they were one: what that file is like, and the
/// filters that make it. Everything gets the size of the largest picture, with black around what
/// has another shape. Files without a picture or a sound get black or silence.
/// For a movie, `skips` says how much to leave out at the start of each. The picture size that is
/// seen for the longest time then counts, so that a short clip does not change the whole movie.
/// `touches` says what else to do to each of its parts.
fn join(all: &[Media], with_video: bool, skips: &[f64], touches: &[Touch]) -> (Media, String) {
    let pixels = |s: &Stream| s.seen().0 * s.seen().1;
    let videos: Vec<_> = all.iter().filter_map(Media::video).filter(|_| with_video).collect();
    let sounds: Vec<_> = all.iter().filter_map(Media::sound).collect();
    let seen = |s: &Stream| match skips {
        [] => 0.0,
        _ => all.iter().filter(|m| m.video().is_some_and(|v| v.seen() == s.seen())).map(|m| m.duration).sum::<f64>(),
    };
    let largest = videos.iter().copied().reduce(|a, b| if (seen(b), pixels(b)) > (seen(a), pixels(a)) { b } else { a });
    let even = |n: f64| (n / 2.0).round().max(1.0) * 2.0;
    let (w, h) = largest.map_or((0.0, 0.0), |v| (even(v.seen().0), even(v.seen().1)));
    let fps = videos.iter().map(|v| v.fps).fold(1.0, f64::max).min(60.0);
    let rate = rate(fps);
    let hz = sounds.first().map_or(48_000, |a| a.sample_rate);
    let hz = if hz > 0 && sounds.iter().all(|a| a.sample_rate == hz) { hz } else { 48_000 };
    let (channels, layout) = if !sounds.is_empty() && sounds.iter().all(|a| a.channels >= 6) { (6, "5.1") } else { (2, "stereo") };

    let (v, a) = (usize::from(largest.is_some()), usize::from(!sounds.is_empty()));
    let mut graph = String::new();
    // Parts that follow each other without going over into one another, and how long each of these groups is.
    let mut groups: Vec<(String, usize, f64)> = vec![];
    let fades = |i: usize| touches.get(i).and_then(|t| t.fade);
    for (i, m) in all.iter().enumerate() {
        let next = fades(i + 1);
        let over = next.filter(|f| !f.black).map_or(0.0, |f| f.lasts.min(touches[i].tail));
        let lasts = m.duration + over;
        let part = |a: &str| skips.get(i).map_or(String::new(), |skip| format!("{a}trim=start={skip:.4}:duration={lasts:.4},{a}setpts=PTS-{skip:.4}/TB,"));
        let (first, then) = touches.get(i).map_or(("", ""), |t| (&t.first, &t.then));
        // The first part has nothing before it, so it can only come out of the black.
        let into = fades(i).filter(|f| f.black || i == 0).map(|f| if i == 0 { f.lasts } else { f.lasts / 2.0 });
        let out = next.filter(|f| f.black).map(|f| f.lasts / 2.0);
        let dim = |name: &str| {
            let into = into.map(|d| format!(",{name}=t=in:st=0:d={d:.3}"));
            let out = out.map(|d| format!(",{name}=t=out:st={:.3}:d={d:.3}", m.duration - d));
            into.unwrap_or_default() + &out.unwrap_or_default()
        };
        if i == 0 || fades(i).is_some_and(|f| !f.black) {
            groups.push((String::new(), 0, 0.0));
        }
        let Some(group) = groups.last_mut() else { continue };
        group.1 += 1;
        group.2 += m.duration;
        if largest.is_some() {
            graph += &match m.video() {
                Some(v) => format!(
                    "[{i}:{}]{first}{}{}scale=iw*sar:ih,scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2,{then}pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={rate}:start_time=0,format=yuv420p{}[v{i}];",
                    v.index, part(""), colours(v), dim("fade")
                ),
                None => format!("color=black:s={w}x{h}:r={rate}:d={lasts:.3},setsar=1,format=yuv420p[v{i}];"),
            };
            group.0 += &format!("[v{i}]");
        }
        if !sounds.is_empty() {
            graph += &match m.sound() {
                Some(a) => format!("[{i}:{}]{}{}aresample={hz}:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts={layout}{}[a{i}];", a.index, part("a"), widen(a), dim("afade")),
                None => format!("anullsrc=r={hz}:cl={layout},atrim=duration={lasts:.3},aformat=sample_fmts=fltp[a{i}];"),
            };
            group.0 += &format!("[a{i}]");
        }
    }
    // The groups go over into each other one by one. What is there so far is made longer for that: its
    // last picture stays and it is silent, so that nothing that follows comes earlier.
    let mut at = 0.0;
    let mut begun = 0;
    for (g, (order, count, lasts)) in groups.iter().enumerate() {
        let last = g + 1 == groups.len();
        let (pv, pa) = if last && g == 0 { ("v".into(), "a".into()) } else { (format!("gv{g}"), format!("ga{g}")) };
        graph += &format!("{order}concat=n={count}:v={v}:a={a}{}{};", if v == 1 { format!("[{pv}]") } else { String::new() }, if a == 1 { format!("[{pa}]") } else { String::new() });
        if g > 0 {
            let d = fades(begun).map_or(0.0, |f| f.lasts);
            let before = if g == 1 { ("gv0".into(), "ga0".into()) } else { (format!("xv{}", g - 1), format!("xa{}", g - 1)) };
            let (ov, oa) = if last { ("v".into(), "a".into()) } else { (format!("xv{g}"), format!("xa{g}")) };
            if v == 1 {
                graph += &format!("[{}]fps={rate},tpad=stop_mode=clone:stop_duration={:.3}[ev{g}];[{pv}]fps={rate}[nv{g}];[ev{g}][nv{g}]xfade=transition=fade:duration={d:.3}:offset={at:.4},format=yuv420p[{ov}];", before.0, d + 0.5);
            }
            if a == 1 {
                graph += &format!("[{}]apad,atrim=duration={:.4}[ea{g}];[ea{g}][{pa}]acrossfade=d={d:.4}[{oa}];", before.1, at + d);
            }
        }
        at += lasts;
        begun += count;
    }
    graph.pop();

    let mut streams = vec![];
    if v == 1 {
        // The file with the best picture decides how much is worth spending.
        let rates = all.iter().filter_map(|m| m.video().map(|s| (if s.bitrate > 0.0 { s.bitrate } else { m.bitrate }, s.codec.as_str())));
        let best = rates.reduce(|a, b| if b.0 * room(b.1) > a.0 * room(a.1) { b } else { a }).unwrap_or_default();
        streams.push(Stream { index: MADE_PICTURE, kind: "video".into(), codec: best.1.into(), bitrate: best.0, width: w, height: h, fps, dot: 1.0, ..Stream::default() });
    }
    if a == 1 {
        let bits = sounds.iter().map(|a| a.bits).max().unwrap_or(0);
        streams.push(Stream { index: MADE_SOUND, kind: "audio".into(), channels, bits, sample_rate: hz, ..Stream::default() });
    }
    (Media { duration: all.iter().map(|m| m.duration).sum(), start: 0.0, bitrate: 0.0, streams, fix: Fix::default(), sound_filter: None, burn: None, more_words: false }, graph)
}

/// Adds filters that lay each of `tops` over the movie that `graph` makes, and play each of `songs`
/// along with it. Their files come after the first `files`, in this order. Each has how much to leave
/// out at its start, except pictures.
fn put_on_top(movie: &mut Media, graph: String, files: usize, tops: &[(&Top, Media, Option<f64>)], songs: &[(&Song, Media, f64)]) -> Result<String, Failure> {
    let (wide, high) = movie.video().map_or((0.0, 0.0), Stream::seen);
    let lasts = movie.duration;
    let heard = movie.sound().map(|a| (a.sample_rate, if a.channels >= 6 { "5.1" } else { "stereo" }));
    let (own, layout) = heard.unwrap_or((48_000, "stereo"));
    // Old recordings with few samples would make the music dull.
    let hz = if songs.is_empty() { own } else { own.max(44_100) };
    // The movie so far gets other names, because [v] and [a] are what comes out in the end.
    let mut out = graph.replace("[a]", "[s]");
    if !tops.is_empty() {
        out = out.replace("[v]", "[m0]");
    }
    if movie.streams.is_empty() {
        // Only silent parts, for a file that is only sound: there was nothing to join.
        out.clear();
    }
    let mut sounds = vec![];
    for (i, (top, look, skip)) in tops.iter().enumerate() {
        let n = files + i;
        let Some(v) = look.streams.iter().find(|s| s.kind == "video") else { return Err(Failure::new("This picture cannot be used.")) };
        let (from, to) = (top.from.max(0.0), top.to.min(lasts));
        let [w, h] = [top.width * wide, top.height * high].map(|n| n.round().max(2.0));
        let time = skip.map_or(String::new(), |skip| format!("trim=start={skip:.4}:duration={:.4},setpts=PTS-{skip:.4}/TB+{from:.4}/TB,", to - from));
        let at_end = if skip.is_some() { "pass" } else { "repeat" };
        out += &format!(
            ";[{n}:{}]{time}{}scale={w}:{h},setsar=1,format=yuva420p[t{i}];[m{i}][t{i}]overlay=x={:.0}:y={:.0}:eof_action={at_end}:enable='gte(t,{from:.4})*lt(t,{to:.4})'[{}]",
            v.index, colours(v), top.left * wide, top.top * high,
            if i + 1 == tops.len() { "v".into() } else { format!("m{}", i + 1) }
        );
        if let (Some(skip), Some(a), true) = (skip, look.sound(), top.sound) {
            out += &format!(
                ";[{n}:{}]{}atrim=start={skip:.4}:duration={:.4},asetpts=PTS-{skip:.4}/TB,aresample={hz}:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts={layout},adelay={:.0}:all=1[s{i}]",
                a.index, widen(a), to - from, from * 1000.0
            );
            sounds.push(format!("[s{i}]"));
        }
    }
    for (i, (song, look, skip)) in songs.iter().enumerate() {
        let Some(a) = look.sound() else { return Err(Failure::new("The added file has no sound.")) };
        let (from, lasts) = (song.from, song.to.min(lasts) - song.from);
        let mut fades = String::new();
        if song.fade_in > 0.0 {
            fades += &format!("afade=t=in:d={:.3},", song.fade_in);
        }
        if song.fade_out > 0.0 {
            fades += &format!("afade=t=out:st={:.3}:d={:.3},", (lasts - song.fade_out).max(0.0), song.fade_out);
        }
        out += &format!(
            ";[{}:{}]{}atrim=start={skip:.4}:duration={lasts:.4},asetpts=PTS-{skip:.4}/TB,aresample={hz}:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts={layout},volume={:.3},{fades}adelay={:.0}:all=1[g{i}]",
            files + tops.len() + i, a.index, widen(a), song.volume, from * 1000.0
        );
        sounds.push(format!("[g{i}]"));
    }
    if sounds.is_empty() {
        if heard.is_some() {
            out += ";[s]anull[a]";
        }
        return Ok(out);
    }
    if heard.is_none() {
        out += &format!(";anullsrc=r={hz}:cl=stereo,atrim=duration={lasts:.3},aformat=sample_fmts=fltp[s]");
        movie.streams.push(Stream { index: MADE_SOUND, kind: "audio".into(), channels: 2, sample_rate: hz, ..Stream::default() });
    }
    if hz != own {
        out += &format!(";[s]aresample={hz}[s0]");
        movie.streams.iter_mut().filter(|s| s.kind == "audio").for_each(|s| s.sample_rate = hz);
    }
    let own = if hz != own { "[s0]" } else { "[s]" };
    out += &format!(";{own}{}amix=inputs={}:duration=first:normalize=0,{LIMITER}[a]", sounds.concat(), sounds.len() + 1);
    Ok(out.trim_start_matches(';').to_owned())
}

/// Whether the files are so alike that they can be joined as they are.
fn alike(all: &[Media], wanted: &Wanted) -> bool {
    let first = &all[0];
    let Some(v) = first.video() else { return false };
    let kin = |m: &Media| (m.video().map(|s| s.kin.clone()), m.sound().map(|s| s.kin.clone()));
    let (w, h) = v.seen();
    wanted.format.is_video()
        && wanted.quality != Level::Small
        && wanted.sound != Level::Small
        && wanted.height.is_none_or(|most| most >= w.min(h))
        && wanted.format.holds_picture(v)
        && first.sound().is_none_or(|a| wanted.format.holds_sound(a))
        && all.iter().all(|m| kin(m) == kin(first))
}

/// The FLAC encoder sizes its blocks after the first piece of sound, and fails when that is tiny.
const FLAC_BLOCKS: &str = "asetnsamples=4096:p=0";

/// Reads one line of what ffmpeg says while it works.
#[derive(Default)]
struct Meter {
    at: f64,
    speed: f64,
}

impl Meter {
    fn read(&mut self, line: &str, duration: f64) -> Option<Progress> {
        let (key, value) = line.split_once('=')?;
        match key {
            "out_time_us" => self.at = value.trim().parse::<f64>().unwrap_or(0.0).max(0.0) / 1e6,
            "speed" => self.speed = value.trim().trim_end_matches('x').parse().unwrap_or(0.0),
            "progress" => {
                let known = duration > 0.0;
                return Some(Progress {
                    percent: known.then(|| (self.at / duration * 100.0).min(100.0)),
                    eta: (known && self.speed > 0.0).then(|| (duration - self.at).max(0.0) / self.speed),
                    again: false,
                });
            }
            _ => {}
        }
        None
    }
}

/// "name.mp4", or "name (2).mp4" when that is taken. Nothing is ever overwritten.
pub fn free_name(folder: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut file = folder.join(format!("{stem}.{extension}"));
    let mut n = 2;
    while file.exists() {
        file = folder.join(format!("{stem} ({n}).{extension}"));
        n += 1;
    }
    file
}

fn size(file: &Path) -> f64 {
    file.metadata().map_or(0.0, |m| m.len() as f64)
}

pub struct Converter {
    tools: PathBuf,
    job: Job,
    /// Whether that was stopped, for what takes several steps.
    stopped: AtomicBool,
    /// For the cut screen, which can be used while something is being converted.
    preview: Mutex<Job>,
    /// For reading subtitles, which takes a while in a long video. Only the newest request matters.
    reader: Job,
    reading: Mutex<()>,
    /// The unfinished file, while there is one.
    part: Mutex<Option<PathBuf>>,
    /// The maker of the graphics card that can encode a codec, or None. Filled in when first needed.
    cards: Mutex<HashMap<&'static str, Option<&'static str>>>,
}

impl Converter {
    pub fn new(tools: PathBuf) -> Self {
        Self { tools, job: Job::default(), stopped: AtomicBool::new(false), preview: Mutex::default(), reader: Job::default(), reading: Mutex::default(), part: Mutex::default(), cards: Mutex::default() }
    }

    fn look(&self, file: &Path) -> Result<Media, Failure> {
        self.look_with(&self.job, file)
    }

    fn look_with(&self, job: &Job, file: &Path) -> Result<Media, Failure> {
        if !file.is_file() {
            return Err(Failure::new("The file was deleted or moved."));
        }
        let mut args: Vec<OsString> = ["-v", "error", "-show_streams", "-show_format", "-show_data_hash", "md5", "-of", "json"].map(Into::into).into();
        args.push(file.into());
        let mut json = String::new();
        job.run(&self.tools.join("ffprobe.exe"), &args, |line| json.push_str(line)).map_err(|e| match e {
            JobError::Failed(_) => Failure::new("This is not a video or audio file, or it is damaged."),
            e => e.into(),
        })?;
        let mut media = parse(&json);
        if json.contains("\"format_name\": \"aac\"") {
            // These do not say how long they are, and ffprobe's guess can be far off. Reading one through is quick.
            let mut args: Vec<OsString> = ["-v", "error", "-nostdin", "-progress", "pipe:1", "-i"].map(Into::into).into();
            args.push(file.into());
            args.extend(["-map", "0:a:0", "-c", "copy", "-f", "null", "-"].map(Into::into));
            let mut meter = Meter::default();
            job.run(&self.tools.join("ffmpeg.exe"), &args, |line| { meter.read(line, 0.0); })?;
            media.duration = meter.at;
        }
        Ok(media)
    }

    pub fn convert(&self, file: &Path, wanted: &Wanted, folder: &Path, on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        self.convert_as(file, self.look(file)?, wanted, folder, &stem, on_progress)
    }

    /// Saves a file with its picture or its speed changed.
    pub fn edit(&self, file: &Path, fix: Fix, wanted: &Wanted, folder: &Path, on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        let stem = format!("{} edited", file.file_stem().unwrap_or_default().to_string_lossy());
        self.convert_as(file, fix.apply(self.look(file)?)?, wanted, folder, &stem, on_progress)
    }

    /// Saves a file with its sound changed, removed, replaced or mixed with another. The picture is
    /// copied where possible.
    pub fn sound(&self, file: &Path, mix: &Mix, wanted: &Wanted, folder: &Path, on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        let mut media = self.look(file)?;
        let stem = format!("{} edited", file.file_stem().unwrap_or_default().to_string_lossy());
        let own = if mix.keep { media.sound() } else { None };
        if wanted.format == Gif {
            return Err(Failure::new("A GIF has no sound. Choose another format."));
        }
        let sane = |v: f64| (0.0..=10.0).contains(&v);
        if !sane(mix.volume) || mix.music.as_ref().is_some_and(|m| !sane(m.volume)) {
            return Err(Failure::new("These changes cannot be made to this file."));
        }
        if own.is_none() && mix.music.is_none() && !wanted.format.is_video() {
            return Err(Failure::new("No sound would be left. Choose a video format or add a sound."));
        }
        // Old recordings with few samples would make the music dull.
        let hz = own.map_or(48_000, |a| a.sample_rate);

        let Some(music) = &mix.music else {
            if !mix.keep {
                media.streams.retain(|s| s.kind != "audio");
            }
            let mut filters = mix.own(hz.max(8_000));
            if mix.volume > 1.0 {
                filters.push(LIMITER.into());
            }
            media.sound_filter = (!filters.is_empty()).then(|| filters.join(","));
            return self.convert_as(file, media, wanted, folder, &stem, on_progress);
        };

        if media.duration <= 0.0 {
            return Err(Failure::new("This file does not say how long it is, so no sound can be added."));
        }
        let added = self.look(&music.file)?;
        let Some(track) = added.sound() else { return Err(Failure::new("The added file has no sound.")) };
        let hz = hz.clamp(44_100, 96_000);
        let (channels, layout) = if own.is_some_and(|a| a.channels >= 6) { (6, "5.1") } else { (2, "stereo") };
        let same = format!("aresample={hz}:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts={layout},apad");
        let lasts = media.duration;
        let mut graph = format!("[1:{}]{}volume={:.3},{same}[m];", track.index, widen(track), music.volume);
        match own {
            Some(a) => {
                let filters: String = mix.own(hz).iter().map(|f| format!("{f},")).collect();
                graph += &format!("[0:{}]{}{filters}{same}[o];[o][m]amix=inputs=2:normalize=0,{LIMITER},atrim=duration={lasts:.3}[a]", a.index, widen(a));
            }
            None => graph += &format!("[m]{LIMITER},atrim=duration={lasts:.3}[a]"),
        }
        let bits = own.map_or(0, |a| a.bits).max(track.bits);
        media.streams.retain(|s| s.kind != "audio");
        media.streams.push(Stream { index: MADE_SOUND, kind: "audio".into(), channels, bits, sample_rate: hz, ..Stream::default() });
        let mut input: Vec<OsString> = vec!["-i".into(), file.into()];
        if music.repeat {
            input.extend(["-stream_loop".into(), "-1".into()]);
        }
        input.extend(["-i".into(), music.file.clone().into()]);
        let source = Source { input, bytes: size(file), media, can_copy: true, skip: None, graph: Some(graph), joined: false };
        self.save(folder, &stem, wanted.format.extension(), |to| self.make(&source, wanted, to, on_progress))
    }

    /// Everything that is said, for showing it over the video. Without `words`, it only stops reading.
    pub fn lines(&self, file: &Path, words: &Words) -> Result<Vec<Line>, Failure> {
        self.reader.cancel();
        let _turn = self.reading.lock().unwrap();
        let mut args: Vec<OsString> = ["-v", "error", "-nostdin"].map(Into::into).into();
        match (&words.file, words.track) {
            (Some(from), _) => args.extend(words_input(from)?),
            (None, Some(track)) => args.extend(["-i".into(), file.into(), "-map".into(), format!("0:{track}").into()]),
            (None, None) => return Ok(vec![]),
        }
        args.extend(["-c:s", "srt", "-f", "srt", "pipe:1"].map(Into::into));
        let mut srt = vec![];
        self.reader.run(&self.tools.join("ffmpeg.exe"), &args, |line| srt.push(line.to_owned())).map_err(|e| match e {
            JobError::Failed(_) => not_words(),
            e => e.into(),
        })?;
        let lines = read_lines(&srt);
        if lines.is_empty() { Err(not_words()) } else { Ok(lines) }
    }

    /// Adds subtitles to a video, draws them into its picture, or saves those inside it as a file.
    pub fn subtitle(&self, file: &Path, words: &Words, way: Way, wanted: &Wanted, folder: &Path, on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        let mut media = self.look(file)?;
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let place = media.streams.iter().filter(|s| s.kind == "subtitle").position(|s| Some(s.index) == words.track && is_text(s));
        let track = media.streams.iter().find(|s| s.kind == "subtitle" && Some(s.index) == words.track && is_text(s));
        let ass = match &words.file {
            Some(f) => f.extension().is_some_and(|e| e.eq_ignore_ascii_case("ass") || e.eq_ignore_ascii_case("ssa")),
            None => track.is_some_and(is_ass),
        };
        let kind = if ass { "ass" } else { "srt" };
        let (input, from) = match (&words.file, track) {
            (Some(f), _) => (words_input(f)?, "0:0".to_owned()),
            (None, Some(t)) => (vec!["-i".into(), file.into()], format!("0:{}", t.index)),
            (None, None) => return Err(Failure::new("This video no longer has these subtitles.")),
        };
        let length = media.duration;
        // Without a word in it, ffmpeg makes an empty file and calls that done.
        let write = |to: &Path, on_progress: &mut dyn FnMut(Progress)| {
            let args = ["-map", &from, "-c:s", kind].map(Into::into);
            self.run(&input, &args, to, length, on_progress).map_err(|e| if words.file.is_some() && !e.cancelled { not_words() } else { e })?;
            let text = fs::read_to_string(to).unwrap_or_default();
            if text.contains(if ass { "Dialogue:" } else { " --> " }) { Ok(()) } else { Err(not_words()) }
        };
        if way == Way::Save {
            // Named like the video, so that players find it.
            let mut on_progress = on_progress;
            return self.save(folder, &name, kind, |to| write(to, &mut on_progress));
        }
        if !wanted.format.is_video() {
            return Err(Failure::new("Choose a video format on the main screen first."));
        }
        if way == Way::Add && wanted.format.words().is_none() {
            return Err(Failure::new("This format cannot hold subtitles. Burn them into the picture, or choose MP4, MKV, MOV or WebM on the main screen."));
        }

        let clean = Temporary::new(kind);
        let stem = format!("{name} edited");
        if way == Way::Add {
            write(&clean.0, &mut |_| {})?;
            media.more_words = true;
            let input = vec!["-i".into(), file.into(), "-i".into(), clean.0.clone().into()];
            let source = Source { input, bytes: size(file) + size(&clean.0), media, can_copy: true, skip: None, graph: None, joined: false };
            return self.save(folder, &stem, wanted.format.extension(), |to| self.make(&source, wanted, to, on_progress));
        }
        let from = match place {
            // Read from the video itself, these come with their own letter shapes.
            Some(n) if ass && words.file.is_none() => format!("{}:si={n}", in_filter(file)),
            _ => {
                write(&clean.0, &mut |_| {})?;
                in_filter(&clean.0)
            }
        };
        let (w, h) = media.video().map_or((0.0, 0.0), Stream::seen);
        // In old videos with wide dots, the letters would come out wide too.
        let shape = if media.video().is_some_and(|v| v.dot != 1.0) { format!(":original_size={w:.0}x{h:.0}") } else { String::new() };
        // Every line in its own direction. Otherwise the full stop of an Arabic line is on the wrong side.
        let direction = if ass { "" } else { ":force_style=Encoding=-1" };
        media.burn = Some(format!("subtitles=filename={from}{shape}{direction},"));
        // Otherwise a player could show them twice.
        media.streams.retain(|s| s.kind != "subtitle");
        self.convert_as(file, media, wanted, folder, &stem, on_progress)
    }

    fn convert_as(&self, file: &Path, media: Media, wanted: &Wanted, folder: &Path, stem: &str, on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        let source = Source { input: vec!["-i".into(), file.into()], bytes: size(file), media, can_copy: true, skip: None, graph: None, joined: false };
        self.save(folder, stem, wanted.format.extension(), |part| self.make(&source, wanted, part, on_progress))
    }

    /// Lets `make` write an unfinished file, and gives it its real name when that worked.
    fn save(&self, folder: &Path, stem: &str, extension: &str, make: impl FnOnce(&Path) -> Result<(), Failure>) -> Result<PathBuf, Failure> {
        let part = folder.join(format!("MMBasicStudio unfinished {}.{extension}", std::process::id()));
        *self.part.lock().unwrap() = Some(part.clone());
        let result = make(&part).and_then(|()| {
            let finished = free_name(folder, stem, extension);
            fs::rename(&part, &finished).map_err(|_| Failure::new("MMBasicStudio may not read this file or save in this folder."))?;
            Ok(finished)
        });
        self.clean();
        result
    }

    pub fn details(&self, file: &Path) -> Result<Details, Failure> {
        let media = self.look_with(&self.preview.lock().unwrap(), file)?;
        if media.duration <= 0.0 {
            return Err(Failure::new("This file does not say how long it is, so it cannot be cut or merged."));
        }
        if !media.streams.iter().any(|s| s.kind == "audio" || (s.kind == "video" && !s.cover)) {
            return Err(Failure::new("This is not a video or audio file, or it is damaged."));
        }
        let (width, height) = media.video().map_or((0.0, 0.0), Stream::seen);
        let tracks = media.streams.iter().filter(|s| s.kind == "subtitle");
        let subtitles = tracks.map(|s| Track { index: s.index, language: s.language.clone(), title: s.title.clone(), text: is_text(s) }).collect();
        Ok(Details { subtitles, width, height, duration: media.duration, video: media.has_video(), sound: media.sound().is_some() })
    }

    /// One picture of the video as a JPEG, for videos that the page cannot play.
    pub fn still(&self, file: &Path, at: f64) -> Result<Vec<u8>, Failure> {
        let job = self.preview.lock().unwrap();
        let picture = std::env::temp_dir().join(format!("MMBasicStudio picture {}.jpg", std::process::id()));
        // Close to the end of some files nothing is found. A little before that, there is a picture.
        for back in [0.0, 0.5, 1.0, 2.0] {
            let mut args: Vec<OsString> = ["-v", "error", "-nostdin", "-y", "-ss"].map(Into::into).into();
            args.extend([format!("{:.3}", (at - back).max(0.0)).into(), "-i".into(), file.into()]);
            args.extend("-map 0:V:0 -frames:v 1 -vf scale=iw*sar:ih,scale=-2:min(480\\,ih) -q:v 4 -f image2 -update 1".split(' ').map(Into::into));
            args.push(picture.clone().into());
            let run = job.run(&self.tools.join("ffmpeg.exe"), &args, |_| {});
            let bytes = fs::read(&picture);
            let _ = fs::remove_file(&picture);
            match (run, bytes) {
                (Err(JobError::Cancelled), _) => return Err(JobError::Cancelled.into()),
                (Ok(_), Ok(bytes)) => return Ok(bytes),
                _ => {}
            }
        }
        Err(Failure::new("There is no picture here."))
    }

    /// When the newest picture until this moment begins. Some are seen for long, such as the last one
    /// of a file with a longer sound. Only looks at the times, without decoding anything.
    fn newest_picture(&self, job: &Job, file: &Path, media: &Media, index: u64, at: f64) -> Option<f64> {
        let until = at + media.start;
        for from in [format!("{:.3}", (until - 5.0).max(media.start)), String::new()] {
            let mut args: Vec<OsString> = ["-v", "error", "-select_streams"].map(Into::into).into();
            args.extend([index.to_string().into(), "-show_entries".into(), "packet=pts_time".into(), "-of".into(), "csv=p=0".into(), "-read_intervals".into()]);
            args.extend([format!("{from}%{:.3}", until + 1.0).into(), file.into()]);
            let mut newest = None;
            let read = job.run(&self.tools.join("ffprobe.exe"), &args, |line| {
                if let Ok(time) = line.trim().trim_end_matches(',').parse::<f64>() {
                    if time <= until + 0.0006 && newest.is_none_or(|n| time > n) {
                        newest = Some(time);
                    }
                }
            });
            if read.is_ok() && newest.is_some() {
                return newest.map(|n| (n - media.start).clamp(0.0, at));
            }
        }
        None
    }

    /// The picture that is seen at a moment of a video, in full size and with all its colours.
    fn frame(&self, job: &Job, file: &Path, at: f64) -> Result<Temporary, Failure> {
        let media = self.look_with(job, file)?;
        let Some(v) = media.video() else { return Err(Failure::new("There is no picture here.")) };
        let to = Temporary::new("png");
        // The newest one until then. TV recordings have to be entered earlier, or they begin at the next full picture.
        let one = 1.0 / v.fps.clamp(1.0, 240.0);
        let (mut at, mut wrong) = (at, None);
        for (i, (enter, back)) in [(one, one), (one, one), (4.0, one), (13.0, one), (20.0, 3.0)].into_iter().enumerate() {
            if i == 1 {
                at = self.newest_picture(job, file, &media, v.index, at).unwrap_or(at);
            }
            // Whole thousandths, because some files cannot count finer than that.
            let from = ((at - enter).max(0.0) * 1000.0).floor() / 1000.0;
            let mut args: Vec<OsString> = ["-v", "error", "-nostdin", "-y", "-ss"].map(Into::into).into();
            args.extend([format!("{from:.4}").into(), "-t".into(), format!("{:.4}", at - from + 1.0).into(), "-i".into(), file.into()]);
            args.extend(["-map".into(), format!("0:{}", v.index).into(), "-vf".into()]);
            let (start, end) = (((at - back).max(0.0) - from).max(0.0), at - from + 0.0006);
            args.push(format!("trim=start={start:.6}:end={end:.6},{}scale=iw*sar:ih:in_color_matrix={},setsar=1,format=rgb24", colours(v), matrix(v)).into());
            args.extend("-fps_mode passthrough -c:v png -f image2 -update 1".split(' ').map(Into::into));
            args.push(to.0.clone().into());
            match job.run(&self.tools.join("ffmpeg.exe"), &args, |_| {}) {
                Err(JobError::Cancelled) => return Err(JobError::Cancelled.into()),
                Ok(()) if size(&to.0) > 0.0 => return Ok(to),
                Ok(()) => {}
                Err(e) => {
                    #[cfg(test)]
                    eprintln!("{file:?} at {at}: {e:?}");
                    wrong = Some(e);
                }
            }
        }
        // Something else can be wrong too, such as a full disk.
        if let Some(e) = wrong {
            return Err(e.into());
        }
        Err(Failure::new("There is no picture here."))
    }

    /// Gives a picture that was made its name in the folder.
    fn keep_picture(picture: &Path, file: &Path, folder: &Path) -> Result<PathBuf, Failure> {
        let part = folder.join(format!("MMBasicStudio unfinished picture {}.png", std::process::id()));
        let to = free_name(folder, &format!("{} picture", file.file_stem().unwrap_or_default().to_string_lossy()), "png");
        let made = fs::copy(picture, &part).and_then(|_| fs::rename(&part, &to));
        if made.is_err() {
            let _ = fs::remove_file(&part);
        }
        made.map(|()| to).map_err(|_| Failure::new("The picture could not be saved in this folder."))
    }

    /// Saves the picture at a moment of a video as PNG. This works while something is being converted.
    pub fn save_picture(&self, file: &Path, at: f64, folder: &Path) -> Result<PathBuf, Failure> {
        let job = self.preview.lock().unwrap();
        Self::keep_picture(&self.frame(&job, file, at)?.0, file, folder)
    }

    /// The same for a movie of this size, with what lies on top of it. For a small video, `start` is the moment in its file.
    pub fn save_movie_picture(&self, layers: &[Layer], tops: &[Top], (w, h): (u32, u32), name: &Path, folder: &Path) -> Result<PathBuf, Failure> {
        if !(2..=16_384).contains(&w) || !(2..=16_384).contains(&h) {
            return Err(Failure::new("There is no picture here."));
        }
        let job = self.preview.lock().unwrap();
        let mut input: Vec<OsString> = ["-v", "error", "-nostdin", "-y"].map(Into::into).into();
        let mut graph = format!("color=black:s={w}x{h}:r=1,format=gbrp[b0]");
        let (mut files, mut count) = (vec![], 0);
        let mut lay = |what: String, x: f64, y: f64| {
            graph += &format!(";{what}[l{count}];[b{count}][l{count}]overlay=x={x:.0}:y={y:.0}:format=gbrp[b{}]", count + 1);
            count += 1;
        };
        for layer in layers {
            let light = format!("format=gbrap,colorchannelmixer=aa={:.4}", layer.light.clamp(0.0, 1.0));
            let Some(path) = &layer.piece.path else {
                lay(format!("color=black:s={w}x{h}:r=1,{light}"), 0.0, 0.0);
                continue;
            };
            let file = self.frame(&job, path, layer.moment)?;
            // It is red, green and blue already, so what its colours meant in the file is over.
            let plain = Stream { kind: "video".into(), ..Stream::default() };
            lay(format!("[{}:v]{}scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,{light}", files.len(), layer.piece.filters(&plain)), 0.0, 0.0);
            input.extend(["-i".into(), file.0.clone().into()]);
            files.push(file);
        }
        for top in tops {
            let file = match (&top.path, top.start) {
                (Some(path), Some(moment)) => self.frame(&job, path, moment)?,
                (path, _) => {
                    let file = Temporary::new("png");
                    match path {
                        Some(path) => fs::copy(path, &file.0).map(|_| ()),
                        None => fs::write(&file.0, &top.png),
                    }.map_err(|_| Failure::new("This picture cannot be used."))?;
                    file
                }
            };
            let [wide, high] = [top.width * f64::from(w), top.height * f64::from(h)].map(|n| n.round().max(2.0));
            lay(format!("[{}:v]scale={wide}:{high},setsar=1,format=gbrap", files.len()), top.left * f64::from(w), top.top * f64::from(h));
            input.extend(["-i".into(), file.0.clone().into()]);
            files.push(file);
        }
        let to = Temporary::new("png");
        input.extend(["-filter_complex".into(), format!("{graph};[b{count}]format=rgb24[v]").into()]);
        input.extend("-map [v] -frames:v 1 -c:v png -f image2 -update 1".split(' ').map(Into::into));
        input.push(to.0.clone().into());
        job.run(&self.tools.join("ffmpeg.exe"), &input, |_| {})?;
        Self::keep_picture(&to.0, name, folder)
    }

    /// Where a copied part can begin: the last full picture at or before `start`. The pictures after
    /// it only say what changed, so they are useless without it.
    fn full_picture(&self, file: &Path, media: &Media, start: f64) -> Result<f64, Failure> {
        let at = start + media.start;
        let mut args: Vec<OsString> = ["-v", "error", "-select_streams", "V:0", "-show_entries", "packet=pts_time,dts_time,flags", "-of", "json", "-read_intervals"].map(Into::into).into();
        args.extend([format!("{:.3}%{:.3}", (at - 12.0).max(media.start), at + 0.5).into(), file.into()]);
        let mut json = String::new();
        self.job.run(&self.tools.join("ffprobe.exe"), &args, |line| json.push_str(line))?;
        let all: Value = serde_json::from_str(&json).unwrap_or_default();
        let full = all["packets"].as_array().into_iter().flatten().filter(|p| p["flags"].as_str().is_some_and(|f| f.starts_with('K')));
        let times = full.map(|p| number(if p["pts_time"].is_null() { &p["dts_time"] } else { &p["pts_time"] }) - media.start);
        Ok(times.filter(|t| *t <= start + 0.001).fold(0.0, f64::max))
    }

    /// Saves a part of a file. It is copied when that can begin where it was marked, and otherwise encoded again.
    /// `name` is what comes after the name of the file, such as "cut".
    pub fn cut(&self, file: &Path, part: &Part, name: &str, folder: &Path, mut on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        let media = self.look(file)?;
        let end = if media.duration > 0.0 { part.end.min(media.duration) } else { part.end };
        let start = part.start.max(0.0);
        // Written this way round so that NaN is refused too.
        if !(end - start > 0.0) {
            return Err(Failure::new("The end must be after the start."));
        }
        let extension = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let stem = format!("{} {name}", file.file_stem().unwrap_or_default().to_string_lossy());
        let video = media.has_video();

        let full = if video { self.full_picture(file, &media, start)? } else { start };

        // Less than one picture apart is the same place.
        if start - full > 0.015 {
            let format = match extension.as_str() {
                "mkv" => Mkv,
                "webm" => Webm,
                _ => Mp4,
            };
            let wanted = Wanted { format, quality: Level::High, height: None, sound: Level::High, fit: None };
            // Enter the file a little before the full picture that the start depends on. TV recordings
            // would otherwise begin at the next full picture.
            let enter = (full - 1.0).max(0.0);
            let media = Media { duration: end - start, ..media };
            let input = vec!["-fflags".into(), "+genpts".into(), "-ss".into(), format!("{enter:.3}").into(), "-i".into(), file.into()];
            let source = Source { input, bytes: size(file), media, can_copy: false, skip: Some(start - enter), graph: None, joined: false };
            return self.save(folder, &stem, format.extension(), |to| self.make(&source, &wanted, to, on_progress));
        }

        // Matroska holds nearly everything, for kinds of files that cannot be written.
        let fallback = if video { "mkv" } else { "mka" };
        let mut copy = |extension: &str| {
            self.save(folder, &stem, extension, |to| {
                // A hair earlier, so that rounding does not leave out the full picture itself.
                let from = (start - 0.002).max(0.0);
                let times = ["-fflags", "+genpts", "-ss", &format!("{from:.3}"), "-t", &format!("{:.3}", end - from), "-i"].map(Into::into);
                self.run(&[&times[..], &[file.into()]].concat(), &copy_plan(&media, extension), to, end - start, &mut on_progress)
            })
        };
        match copy(&extension) {
            Err(e) if extension != fallback && !e.cancelled && e.error != "The disk is full." => copy(fallback),
            result => result,
        }
    }

    /// Joins files into one, in this order.
    pub fn merge(&self, files: &[PathBuf], wanted: &Wanted, folder: &Path, mut on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        if files.len() < 2 {
            return Err(Failure::new("Merging needs at least two files."));
        }
        let all = files.iter().map(|f| self.look(f)).collect::<Result<Vec<_>, _>>()?;
        if all.iter().any(|m| m.duration <= 0.0) {
            return Err(Failure::new("This file does not say how long it is, so it cannot be cut or merged."));
        }
        let video = wanted.format.is_video();
        if video && !all.iter().any(Media::has_video) {
            return Err(Failure::new("None of these files has video. Choose an audio format."));
        }
        if !video && all.iter().any(|m| m.sound().is_none()) {
            return Err(Failure::new("One of these files has no sound."));
        }
        let extension = wanted.format.extension();
        let stem = format!("{} merged", files[0].file_stem().unwrap_or_default().to_string_lossy());
        let bytes = files.iter().map(|f| size(f)).sum();

        if alike(&all, wanted) && wanted.fit.is_none_or(|mb| bytes < mb * 1e6 * 0.98) {
            match self.save(folder, &stem, extension, |to| self.join_copies(files, &all, wanted, to, &mut on_progress)) {
                Err(e) if !e.cancelled && e.error != "The disk is full." => {}
                result => return result,
            }
        }
        let (media, graph) = join(&all, video, &[], &[]);
        let input: Vec<OsString> = files.iter().flat_map(|f| ["-i".into(), f.into()]).collect();
        // Windows does not start a program with a longer command than about 32,000 letters.
        if input.iter().map(|a| a.len() + 3).sum::<usize>() > 30_000 {
            return Err(Failure::new("These are too many files to merge at once."));
        }
        let source = Source { input, bytes, media, can_copy: false, skip: None, graph: Some(graph), joined: true };
        self.save(folder, &stem, extension, |to| self.make(&source, wanted, to, on_progress))
    }

    /// What ffmpeg needs to read a file from `start` on, and how much of that to leave out at the
    /// start. As when cutting, it enters a little before the full picture that the start depends on.
    fn enter(&self, path: &Path, media: &Media, picture: bool, start: f64, end: f64) -> Result<(Vec<OsString>, f64), Failure> {
        let full = if picture && media.has_video() && start > 0.0 { self.full_picture(path, media, start)? } else { start };
        // The command has three digits, and the picture is chosen by what is left.
        let enter = ((full - 1.0).max(0.0) * 1000.0).round() / 1000.0;
        let mut input: Vec<OsString> = ["-fflags", "+genpts"].map(Into::into).into();
        if enter > 0.0 {
            input.extend(["-ss".into(), format!("{enter:.3}").into()]);
        }
        input.extend(["-t".into(), format!("{:.3}", end - enter + 1.0).into(), "-i".into(), path.into()]);
        Ok((input, start - enter))
    }

    /// How large a picture is, if it can be used.
    pub fn picture(&self, file: &Path) -> Result<(f64, f64), Failure> {
        let media = self.look_with(&self.preview.lock().unwrap(), file)?;
        let size = media.streams.iter().find(|s| s.kind == "video").map(Stream::seen).filter(|(w, h)| *w > 0.0 && *h > 0.0);
        size.ok_or_else(|| Failure::new("This picture cannot be used."))
    }

    /// Pictures of a file from `at` on, `count` of them, one after another as plain dots.
    fn dots(&self, path: &Path, media: &Media, at: f64, count: usize, (w, h): (usize, usize), grey: bool) -> Result<Vec<u8>, Failure> {
        let Some(v) = media.video() else { return Ok(vec![]) };
        let fps = v.fps.min(60.0);
        let lasts = count as f64 / fps;
        let (mut args, skip) = self.enter(path, media, true, at, at + lasts)?;
        let (rate, kind) = (rate(fps), if grey { "gray" } else { "yuv420p" });
        args.extend(["-filter_complex".into(), format!(
            "[0:{}]trim=start={skip:.4}:duration={lasts:.4},setpts=PTS-{skip:.4}/TB,{}scale=iw*sar:ih,scale={w}:{h}:out_range=tv,setsar=1,fps={rate}:start_time=0,tpad=stop=-1:stop_mode=clone,trim=end_frame={count},format={kind}[v]",
            v.index, colours(v)
        ).into()]);
        args.extend(["-map", "[v]", "-f", "rawvideo"].map(Into::into));
        let to = Temporary::new("raw");
        self.step(&args, &to.0)?;
        fs::read(&to.0).map_err(|_| Failure::new("The disk is full."))
    }

    /// Runs ffmpeg for a part of the work.
    fn step(&self, args: &[OsString], to: &Path) -> Result<(), Failure> {
        let result = self.run(args, &[], to, 0.0, |_| {});
        if self.stopped.load(Ordering::Relaxed) {
            return Err(JobError::Cancelled.into());
        }
        result
    }

    /// Makes a file of a part that plays backwards, stands still or shakes less, because these need more
    /// than one look at it. `tell` hears how many seconds are done.
    fn get_ready(&self, path: &Path, media: &Media, piece: &Piece, part: Part, video: bool, mut tell: impl FnMut(f64)) -> Result<(Temporary, Media), Failure> {
        let lasts = part.end - part.start;
        let full = || Failure::new("The disk is full.");
        let mut ready = Media { duration: lasts, start: 0.0, streams: vec![], ..media.clone() };
        let mut args: Vec<OsString> = vec![];
        let pictures = Temporary::new("m4v");
        if let Some(v) = media.video().filter(|_| video) {
            let fps = v.fps.min(60.0);
            let (w, h) = v.seen();
            let [w, h] = [w, h].map(|n| (n / 2.0).round().max(1.0) as usize * 2);
            let size = w * h * 3 / 2;
            let count = (lasts * fps).round().max(1.0) as usize;
            // A few at a time, so that a long part does not fill the memory.
            let some = (200_000_000 / size).clamp(1, 120);
            let (from, whole) = if let Some(at) = piece.still { (at.max(0.0), 1) } else { (part.start, count) };
            let blocks: Vec<(usize, usize)> = (0..whole).step_by(some).map(|a| (a, some.min(whole - a))).collect();
            let time = |n: usize| from + n as f64 / fps;

            let mut calm = None;
            if piece.steady && piece.still.is_none() {
                let (sw, sh) = (steady::SMALL, (steady::SMALL as f64 * h as f64 / w as f64).round().clamp(32.0, 1280.0) as usize);
                let mut moves: Vec<Option<Move>> = vec![];
                let mut last: Option<Grey> = None;
                for &(a, n) in &blocks {
                    let dots = self.dots(path, media, time(a), n, (sw, sh), true)?;
                    for i in 0..n {
                        // Where the file has no more pictures, nothing moves.
                        let now = dots.get(i * sw * sh..(i + 1) * sw * sh).map(|d| Grey::new(sw, sh, d));
                        if a + i > 0 {
                            moves.push(last.as_ref().zip(now.as_ref()).and_then(|(a, b)| steady::between(a, b)));
                        }
                        last = now;
                    }
                    tell((a + n) as f64 / fps);
                }
                calm = Some(steady::calm(&moves, fps, h as f64 / w as f64));
            }

            let mut all = fs::File::create(&pictures.0).map_err(|_| full())?;
            let order: Vec<_> = if piece.reverse { blocks.iter().rev().collect() } else { blocks.iter().collect() };
            let mut made = 0;
            for &(a, n) in order {
                let mut dots = self.dots(path, media, time(a), n, (w, h), false)?;
                // The sound of a file can be longer than its picture. The last picture then stays.
                let mut back = 0.0;
                while dots.len() < size && back < 8.0 {
                    back = if back == 0.0 { 0.25 } else { back * 2.0 };
                    let some = (back * fps).ceil() as usize;
                    dots = self.dots(path, media, (time(a) - back).max(0.0), some.min(120), (w, h), false)?;
                    if dots.len() >= size {
                        dots = dots[dots.len() - size..].repeat(n);
                    }
                }
                if dots.len() != size * n {
                    return Err(Failure::new("There is no picture here."));
                }
                if let Some((to, zoom)) = &calm {
                    steady::apply(&mut dots, w, h, &to[a..a + n], *zoom);
                }
                let raw = Temporary::new("raw");
                let mut file = fs::File::create(&raw.0).map_err(|_| full())?;
                for i in 0..n {
                    let i = if piece.reverse { n - 1 - i } else { i };
                    file.write_all(&dots[i * size..(i + 1) * size]).map_err(|_| full())?;
                }
                drop((file, dots));
                let block = Temporary::new("m4v");
                let mut args: Vec<OsString> = ["-f", "rawvideo", "-pix_fmt", "yuv420p", "-s"].map(Into::into).into();
                args.extend([format!("{w}x{h}").into(), "-r".into(), rate(fps).into(), "-i".into(), raw.0.clone().into()]);
                if piece.still.is_some() {
                    args.extend(["-vf".into(), "loop=loop=-1:size=1".into(), "-frames:v".into(), count.to_string().into(), "-g".into(), "250".into()]);
                } else {
                    args.extend(["-g", "1"].map(Into::into));
                }
                args.extend(["-c:v", "mpeg4", "-q:v", "1", "-qmin", "1", "-f", "m4v"].map(Into::into));
                self.step(&args, &block.0)?;
                let mut block = fs::File::open(&block.0).map_err(|_| full())?;
                std::io::copy(&mut block, &mut all).map_err(|_| full())?;
                made += n;
                if piece.still.is_none() {
                    tell(made as f64 / fps + if calm.is_some() { lasts } else { 0.0 });
                }
            }
            drop(all);
            args.extend(["-r".into(), rate(fps).into(), "-f".into(), "m4v".into(), "-i".into(), pictures.0.clone().into()]);
            let mut v = Stream { index: 0, width: w as f64, height: h as f64, fps, dot: 1.0, turned: false, ..v.clone() };
            if !colours(&v).is_empty() {
                // These were changed above.
                v.meaning = ["bt709".into(), "bt709".into(), "bt709".into()];
                v.transfer.clear();
            }
            ready.streams.push(v);
        }
        let n = ready.streams.len() as u64;
        let mut sound = None;
        if let Some(a) = media.sound().filter(|_| piece.still.is_none()) {
            let (read, skip) = self.enter(path, media, false, part.start, part.end)?;
            args.extend(read);
            let back = if piece.reverse { ",areverse" } else { "" };
            sound = Some(format!("[{n}:{}]atrim=start={skip:.4}:duration={lasts:.4},asetpts=PTS-{skip:.4}/TB,aresample=async=1:first_pts=0,apad,atrim=duration={lasts:.4}{back}[a]", a.index));
            ready.streams.push(Stream { index: n, ..a.clone() });
        }
        if n == 1 {
            args.extend(["-map", "0:v", "-c:v", "copy"].map(Into::into));
        }
        if let Some(sound) = sound {
            args.extend(["-filter_complex".into(), sound.into(), "-map".into(), "[a]".into(), "-c:a".into(), "pcm_f32le".into()]);
        }
        let file = Temporary::new("mkv");
        self.step(&args, &file.0)?;
        Ok((file, ready))
    }

    /// Makes one video out of parts of several files, in this order, with `tops` over it
    /// and `songs` along with it.
    pub fn movie(&self, pieces: &[Piece], tops: &[Top], songs: &[Song], wanted: &Wanted, folder: &Path, mut on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        self.stopped.store(false, Ordering::Relaxed);
        let video = wanted.format.is_video();
        let mut known: HashMap<&Path, Media> = HashMap::new();
        let (mut all, mut skips, mut input) = (vec![], vec![], Vec::<OsString>::new());
        // Written this way round so that NaN is refused too.
        let sane = |s: &Song| s.from >= 0.0 && s.to > s.from && s.start >= 0.0 && (0.0..=10.0).contains(&s.volume) && s.fade_in >= 0.0 && s.fade_out >= 0.0;
        if !songs.iter().all(sane) {
            return Err(Failure::new("These changes cannot be made to this file."));
        }
        // A black part or a still picture has nothing to hear, unless another sound plays there.
        let pieces: Vec<_> = pieces.iter().filter(|p| video || (p.path.is_some() && p.still.is_none()) || !songs.is_empty()).collect();
        let lasting = |p: &Piece| (p.part.end - p.part.start).max(0.0);
        let mut touches: Vec<Touch> = vec![];
        // Some parts are made ready first. This is how much of all the work that is, in seconds of video.
        let whole: f64 = pieces.iter().map(|p| lasting(p)).sum();
        let extra = |p: &Piece| if p.path.is_some() && p.still.is_none() { lasting(p) * (f64::from(u8::from(p.reverse || p.steady && video)) + f64::from(u8::from(p.steady && video))) } else { 0.0 };
        let before: f64 = pieces.iter().map(|p| extra(p)).sum();
        let (begun, mut done) = (Instant::now(), 0.0);
        let mut report = |p: Option<Progress>, done: f64| {
            let part = (done + p.as_ref().and_then(|p| p.percent).unwrap_or(0.0) / 100.0 * whole) / (before + whole);
            let left = (part > 0.02).then(|| begun.elapsed().as_secs_f64() / part * (1.0 - part));
            on_progress(if before > 0.0 { Progress { percent: Some((part * 100.0).min(100.0)), eta: left, again: p.is_some_and(|p| p.again) } } else { p.unwrap_or(Progress { percent: None, eta: None, again: false }) });
        };
        // Kept until the movie is made.
        let mut made_ready = vec![];
        for (i, piece) in pieces.iter().enumerate() {
            let Piece { path, part, .. } = piece;
            let most = |k: usize| pieces.get(k).map_or(f64::MAX, |p| lasting(p) / 2.0);
            let fade = piece.fade.map(|f| Fade { lasts: f.lasts.min(most(i)).min(if i > 0 { most(i - 1) } else { f64::MAX }), ..f }).filter(|f| f.lasts > 0.01);
            let mut touch = Touch { fade, ..Touch::default() };
            let path = path.as_ref().filter(|_| video || piece.still.is_none());
            let start = part.start.max(0.0);
            let Some(path) = path else {
                let lasts = part.end - part.start;
                if !(lasts > 0.0) {
                    return Err(Failure::new("The end must be after the start."));
                }
                // Not used, but every part has its place among the files.
                input.extend(["-f", "lavfi", "-t", "0.1", "-i", "color=black:s=16x16"].map(Into::into));
                skips.push(0.0);
                touches.push(touch);
                all.push(Media { duration: lasts, start: 0.0, bitrate: 0.0, streams: vec![], fix: Fix::default(), sound_filter: None, burn: None, more_words: false });
                continue;
            };
            if !known.contains_key(path.as_path()) {
                known.insert(path.as_path(), self.look(path)?);
            }
            let media = &known[path.as_path()];
            let end = if media.duration > 0.0 && piece.still.is_none() { part.end.min(media.duration) } else { part.end };
            // Written this way round so that NaN is refused too.
            if !(end - start > 0.0) {
                return Err(Failure::new("The end must be after the start."));
            }
            if piece.still.is_some() || piece.reverse || (piece.steady && video && media.has_video()) {
                let at = done;
                let (file, ready) = self.get_ready(path, media, piece, Part { start, end }, video, |seconds| report(None, at + seconds))?;
                done += extra(piece);
                // It has to say what its colours mean, or they would change beside other parts.
                if let Some(v) = ready.video() {
                    touch.then = piece.filters(v);
                    let [matrix, primaries, transfer] = v.meaning.clone().map(|m| if m.is_empty() { "unknown".into() } else { m });
                    touch.first = format!("setparams=range=tv:colorspace={matrix}:color_primaries={primaries}:color_trc={transfer},");
                }
                input.extend(["-i".into(), file.0.clone().into()]);
                made_ready.push(file);
                skips.push(0.0);
                touches.push(touch);
                all.push(ready);
                continue;
            }
            if let Some(v) = media.video() {
                touch.then = piece.filters(v);
            }
            // If the next part comes up over this one, it goes on below it.
            touch.tail = pieces.get(i + 1).and_then(|p| p.fade).filter(|f| !f.black).map_or(0.0, |f| f.lasts.min(media.duration - end).max(0.0));
            let (read, skip) = self.enter(path, media, video, start, end + touch.tail)?;
            input.extend(read);
            skips.push(skip);
            touches.push(touch);
            all.push(Media { duration: end - start, ..media.clone() });
        }
        let Some(first) = pieces.iter().find_map(|p| p.path.as_ref()) else { return Err(Failure::new("The movie has no parts.")) };
        if video && !all.iter().any(Media::has_video) {
            return Err(Failure::new("None of these files has video. Choose an audio format."));
        }
        if !video && songs.is_empty() && all.iter().any(|m| m.sound().is_none()) {
            return Err(Failure::new("One of these files has no sound."));
        }
        let (mut media, mut graph) = join(&all, video, &skips, &touches);
        // Kept until the movie is made.
        let mut pictures = vec![];
        let tops = if video { tops } else { &[] };
        if !tops.is_empty() || !songs.is_empty() {
            let mut made = vec![];
            for top in tops {
                let file = match &top.path {
                    Some(file) => file.clone(),
                    None => {
                        let picture = Temporary::new("png");
                        fs::write(&picture.0, &top.png).map_err(|_| Failure::new("The disk is full."))?;
                        let file = picture.0.clone();
                        pictures.push(picture);
                        file
                    }
                };
                let look = self.look(&file)?;
                let skip = match top.start {
                    Some(start) => {
                        let (read, skip) = self.enter(&file, &look, true, start, start + top.to - top.from)?;
                        input.extend(read);
                        Some(skip)
                    }
                    None => {
                        input.extend(["-i".into(), file.into()]);
                        None
                    }
                };
                made.push((top, look, skip));
            }
            let mut heard = vec![];
            // What would begin after the end of the movie is never heard.
            for song in songs.iter().filter(|s| s.from < media.duration - 0.01) {
                let look = self.look(&song.path)?;
                let (read, skip) = self.enter(&song.path, &look, false, song.start, song.start + song.to - song.from)?;
                input.extend(read);
                heard.push((song, look, skip));
            }
            graph = put_on_top(&mut media, graph, all.len(), &made, &heard)?;
        }
        // Windows does not start a program with a longer command than about 32,000 letters.
        if input.iter().map(|a| a.len() + 3).sum::<usize>() > 30_000 {
            return Err(Failure::new("This movie has too many parts to save at once."));
        }
        let stem = format!("{} movie", first.file_stem().unwrap_or_default().to_string_lossy());
        let source = Source { input, bytes: 0.0, media, can_copy: false, skip: None, graph: Some(graph), joined: true };
        self.save(folder, &stem, wanted.format.extension(), |to| self.make(&source, wanted, to, |p| report(Some(p), before)))
    }

    fn join_copies(&self, files: &[PathBuf], all: &[Media], wanted: &Wanted, to: &Path, on_progress: impl FnMut(Progress)) -> Result<(), Failure> {
        let extension = wanted.format.extension();
        let failed = || Failure::new("This file could not be converted. It may be damaged.");
        let list = std::env::temp_dir().join(format!("MMBasicStudio list {}.txt", std::process::id()));
        let lines = files.iter().map(|f| format!("file '{}'\n", f.to_string_lossy().replace('\'', "'\\''")));
        fs::write(&list, lines.collect::<String>()).map_err(|_| failed())?;
        let input = ["-f", "concat", "-safe", "0", "-i"].map(Into::into);
        let mut args: Vec<String> = vec![];
        for s in [all[0].video(), all[0].sound()].into_iter().flatten() {
            args.extend(["-map".into(), format!("0:{}", s.index)]);
        }
        args.extend(["-c", "copy"].map(Into::into));
        if wanted.format == Hevc {
            args.extend(["-tag:v", "hvc1"].map(Into::into));
        }
        if matches!(extension, "mp4" | "mov") {
            args.extend(["-movflags", "+faststart"].map(Into::into));
        }
        let total: f64 = all.iter().map(|m| m.duration).sum();
        let run = self.run(&[&input[..], &[list.clone().into()]].concat(), &args, to, total, on_progress);
        let _ = fs::remove_file(&list);
        run?;
        // ffmpeg leaves out what it cannot join without calling that a failure.
        let made = self.look(to)?.duration;
        if (made - total).abs() > 0.2 * files.len() as f64 { Err(failed()) } else { Ok(()) }
    }

    /// Runs ffmpeg once.
    fn run(&self, input: &[OsString], args: &[String], to: &Path, duration: f64, mut on_progress: impl FnMut(Progress)) -> Result<(), Failure> {
        let mut all: Vec<OsString> = ["-v", "error", "-nostdin", "-y", "-progress", "pipe:1"].map(Into::into).into();
        all.extend_from_slice(input);
        all.extend(args.iter().map(Into::into));
        all.push(to.into());
        // The filters for many files make the command longer than Windows allows, so they go in a file.
        let filters = Temporary::new("filters.txt");
        if let Some(i) = all.iter().position(|a| a == "-filter_complex").filter(|i| all[i + 1].len() > 4_000) {
            fs::write(&filters.0, all[i + 1].to_string_lossy().as_bytes()).map_err(|_| Failure::new("The disk is full."))?;
            all[i] = "-/filter_complex".into();
            all[i + 1] = filters.0.clone().into();
        }
        let mut meter = Meter::default();
        self.job.run(&self.tools.join("ffmpeg.exe"), &all, |line| {
            if let Some(p) = meter.read(line, duration) {
                on_progress(p);
            }
        })?;
        Ok(())
    }

    /// Finds the graphics card for a codec by letting each kind encode a few pictures.
    fn card(&self, codec: &'static str) -> Result<Option<&'static str>, Failure> {
        #[cfg(test)]
        if std::env::var_os("NO_CARD").is_some() {
            return Ok(None);
        }
        if let Some(known) = self.cards.lock().unwrap().get(codec) {
            return Ok(*known);
        }
        let mut found = None;
        for maker in ["nvenc", "qsv", "amf"] {
            let args = format!("-v error -nostdin -f lavfi -i testsrc2=s=640x360:d=0.2 -pix_fmt nv12 -c:v {codec}_{maker} -b:v 1M -f null -");
            match self.job.run(&self.tools.join("ffmpeg.exe"), &args.split(' ').collect::<Vec<_>>(), |_| {}) {
                Ok(()) => {
                    found = Some(maker);
                    break;
                }
                Err(JobError::Failed(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.cards.lock().unwrap().insert(codec, found);
        Ok(found)
    }

    /// Makes a new file as long as the source's `media` says, trying again until it fits a size limit.
    fn make(&self, source: &Source, wanted: &Wanted, part: &Path, mut on_progress: impl FnMut(Progress)) -> Result<(), Failure> {
        let media = &source.media;
        let limit = wanted.fit.filter(|_| !wanted.format.is_exact()).map(|mb| mb * 1e6);
        let mut budget = limit.map(|bytes| Budget { bytes, shrink: 1.0 });
        // Copying keeps the size, so with a limit it only helps when the file is small enough already.
        let mut copy = source.can_copy && limit.is_none_or(|l| source.bytes <= l);
        let mut tries = 0;
        let mut try_card = true;
        loop {
            let mut planned = plan(media, wanted, copy, budget, None)?;
            let mut card = None;
            if let Some(codec) = wanted.format.on_card().filter(|_| try_card && !planned.join(" ").contains("-c:v copy")) {
                card = self.card(codec)?;
                planned = plan(media, wanted, copy, budget, card)?;
            }
            let mut args = source.feed(planned.clone());
            if let Some(skip) = source.skip {
                args.extend(["-ss".into(), format!("{skip:.3}"), "-t".into(), format!("{:.3}", media.duration)]);
            }
            match self.run(&source.input, &args, part, media.duration, |p| on_progress(Progress { again: tries > 0, ..p })) {
                Ok(()) => {
                    let (Some(limit), Some(now)) = (limit, budget.as_mut()) else { return Ok(()) };
                    let made = size(part);
                    if made <= limit {
                        return Ok(());
                    }
                    if copy {
                        copy = false;
                        continue;
                    }
                    tries += 1;
                    if tries == 6 {
                        return Err(Failure::new("This size is too small for this file. Choose a larger one."));
                    }
                    // The encoder keeps to its bitrate, unless the picture has more detail than that can
                    // hold. Then only a smaller picture helps.
                    if wanted.format == Gif {
                        now.shrink *= (limit / made).sqrt() * 0.95;
                    } else if wanted.format.is_video() && made > limit * 1.1 {
                        now.shrink *= 2.0 / 3.0;
                    } else {
                        now.bytes *= limit / made * 0.97;
                    }
                }
                // Cards refuse some picture sizes, and can be busy with something else.
                Err(e) if card.is_some() && !e.cancelled && e.error != "The disk is full." => try_card = false,
                // Some files have parts that cannot be copied into another format. Encoding them again works.
                Err(e) if copy && !e.cancelled && e.error != "The disk is full." && plan(media, wanted, false, budget, None)? != planned => copy = false,
                Err(e) => return Err(e),
            }
        }
    }

    fn clean(&self) {
        let Some(part) = self.part.lock().unwrap().take() else { return };
        // Windows can hold on to the file for a moment after ffmpeg was stopped.
        for _ in 0..20 {
            if !part.exists() || fs::remove_file(&part).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn cancel(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.job.cancel()
    }

    pub fn close(&self) {
        self.reader.cancel();
        self.cancel();
        self.clean();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{process::Command, sync::Arc, time::Instant};

    struct Place(PathBuf);
    impl Place {
        fn new(name: &str) -> Self {
            // Arabic letters and a space, as real folders have.
            let dir = std::env::temp_dir().join(format!("mmbs {name} تجربة {}", std::process::id()));
            fs::create_dir_all(dir.join("out")).unwrap();
            Self(dir)
        }
        fn make(&self, name: &str, args: &str) -> PathBuf {
            let file = self.0.join(name);
            let done = ffmpeg().args(["-v", "error", "-y"]).args(args.split(' ')).arg(&file).output().unwrap();
            assert!(done.status.success(), "could not make {name}: {:?} {}", done.status, String::from_utf8_lossy(&done.stderr));
            file
        }
        fn out(&self) -> PathBuf {
            self.0.join("out")
        }
    }
    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn tools() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor")
    }
    /// Without a console of its own, a closing terminal can stop it halfway.
    fn ffmpeg() -> Command {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new(tools().join("ffmpeg.exe"));
        command.creation_flags(0x0800_0000).stdin(std::process::Stdio::null());
        command
    }
    const PICTURE: &str = "-f lavfi -i testsrc2=s=641x361:r=25:d=3";
    const SOUND: &str = "-f lavfi -i sine=d=3";

    fn codecs(m: &Media) -> Vec<&str> {
        m.streams.iter().map(|s| s.codec.as_str()).collect()
    }

    #[test]
    fn a_card_that_cannot_do_it_is_no_problem() {
        let place = Place::new("card");
        let source = place.make("clip.avi", &format!("{PICTURE} {SOUND} -c:v mpeg4 -c:a libmp3lame"));
        // No PC has a card of this maker, and nothing asks for one when the picture is copied.
        for format in [Mp4, Hevc, Mkv, Mov] {
            let c = Converter::new(tools());
            c.cards.lock().unwrap().insert(format.on_card().unwrap(), Some("none"));
            for fit in [None, Some(0.4)] {
                let file = c.convert(&source, &Wanted { fit, ..ask(format) }, &place.out(), |_| {}).unwrap();
                let made = c.look(&file).unwrap();
                assert!((made.duration - 3.0).abs() < 0.3 && made.video().unwrap().width == 640.0, "{file:?}");
                assert!(fit.is_none_or(|mb| size(&file) <= mb * 1e6));
            }
        }
        let c = Converter::new(tools());
        let clip = c.convert(&source, &ask(Mp4), &place.out(), |_| {}).unwrap();
        let c = Converter::new(tools());
        c.convert(&clip, &ask(Mkv), &place.out(), |_| {}).unwrap();
        assert!(c.cards.lock().unwrap().is_empty());
    }

    #[test]
    fn every_format_from_every_kind() {
        let place = Place::new("all");
        let c = Converter::new(tools());
        let sources = [
            place.make("odd size.avi", &format!("{PICTURE} {SOUND} -c:v mpeg4 -c:a libmp3lame")),
            place.make("ten bit.mkv", &format!("{PICTURE} {SOUND} -vf scale=640:360,format=yuv420p10le -c:v libkvazaar -c:a flac")),
            place.make("surround.webm", &format!("{PICTURE} {SOUND} -c:v libvpx-vp9 -cpu-used 8 -deadline realtime -c:a libopus -ac 6")),
            place.make("old.wmv", &format!("{PICTURE} {SOUND} -vf scale=640:360 -c:v wmv2 -c:a wmav2")),
        ];
        for source in &sources {
            for (format, wanted) in [(Mp4, "h264 aac"), (Mkv, ""), (Webm, "vp9 opus"), (Mp3, "mp3"), (M4a, "aac"), (Wav, "pcm"), (Flac, "flac"),
                (Hevc, "hevc aac"), (Mov, "h264 aac"), (Avi, "mpeg4 mp3"), (Wmv, "wmv2 wmav2"), (Gif, "gif"), (Aac, "aac"), (Ogg, "vorbis"), (Opus, "opus"), (Wma, "wmav2")] {
                let mut last = None;
                let file = c.convert(source, &ask(format), &place.out(), |p| last = p.percent).unwrap_or_else(|e| panic!("{source:?} {format:?}: {}", e.error));
                let made = c.look(&file).unwrap();
                assert!((made.duration - 3.0).abs() < 0.3, "{file:?} lasts {}", made.duration);
                assert!(last.unwrap() > 90.0);
                let found = codecs(&made).join(" ");
                let ok = match format {
                    Mp4 => found == "h264 aac" || found == "h264 mp3",
                    Mkv => made.streams.len() == 2,
                    Hevc => found == "hevc aac" || found == "hevc mp3",
                    Mov | Avi | Wmv | Gif => found == wanted,
                    _ => found.starts_with(wanted),
                };
                assert!(ok, "{file:?} has {found}");
            }
            assert!(source.exists());
        }
        // Four sources, sixteen formats, and no unfinished files.
        assert_eq!(fs::read_dir(place.out()).unwrap().count(), 64);
    }

    #[test]
    fn copies_what_fits_and_keeps_names_free() {
        let place = Place::new("copy");
        let c = Converter::new(tools());
        fs::write(place.0.join("s.srt"), "1\n00:00:00,500 --> 00:00:02,000\nمرحبا\n").unwrap();
        let film = place.0.join("film.mkv");
        let ok = ffmpeg()
            .args(["-v", "error"]).args(PICTURE.split(' ')).args(SOUND.split(' '))
            .arg("-i").arg(place.0.join("s.srt"))
            .args("-map 0 -map 1 -map 2 -vf scale=640:360,format=yuv420p -c:v libopenh264 -c:a aac -c:s srt".split(' '))
            .arg(&film).status().unwrap();
        assert!(ok.success());
        let media = c.look(&film).unwrap();
        let args = plan(&media, &ask(Mp4), true, None, None).unwrap().join(" ");
        assert!(args.contains("-c:v copy") && args.contains("-c:a:0 copy"), "{args}");
        let one = c.convert(&film, &ask(Mp4), &place.out(), |_| {}).unwrap();
        let two = c.convert(&film, &ask(Mp4), &place.out(), |_| {}).unwrap();
        assert_eq!(one.file_name().unwrap(), "film.mp4");
        assert_eq!(two.file_name().unwrap(), "film (2).mp4");
        assert_eq!(codecs(&c.look(&one).unwrap()), ["h264", "aac", "mov_text"]);
        let back = c.convert(&one, &ask(Mkv), &place.out(), |_| {}).unwrap();
        assert_eq!(codecs(&c.look(&back).unwrap()), ["h264", "aac", "subrip"]);
    }

    #[test]
    fn keeps_the_cover_and_handles_hdr() {
        let place = Place::new("cover");
        let c = Converter::new(tools());
        let song = place.make("song.mp3", &format!("{SOUND} -f lavfi -i color=red:s=200x200 -map 0 -map 1 -frames:v 1 -c:v mjpeg -disposition:v attached_pic"));
        for format in [M4a, Flac, Mp3] {
            let file = c.convert(&song, &ask(format), &place.out(), |_| {}).unwrap();
            assert!(c.look(&file).unwrap().streams.iter().any(|s| s.cover), "{file:?}");
        }
        assert_eq!(c.convert(&song, &ask(Mp4), &place.out(), |_| {}).unwrap_err().error, "This file has no video. Choose an audio format.");
        let hdr = place.make("hdr.mkv", &format!("{PICTURE} -vf scale=640:360,format=yuv420p10le,setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc:range=tv -c:v libsvtav1 -preset 10"));
        assert_eq!(c.look(&hdr).unwrap().streams[0].transfer, "smpte2084");
        let file = c.convert(&hdr, &ask(Mp4), &place.out(), |_| {}).unwrap();
        let made = c.look(&file).unwrap();
        assert_eq!((made.streams[0].codec.as_str(), made.streams[0].transfer.as_str()), ("h264", "bt709"));
        assert_eq!(c.convert(&hdr, &ask(Mp3), &place.out(), |_| {}).unwrap_err().error, "This file has no sound.");
    }

    #[test]
    fn bad_files_and_cancelling_leave_nothing() {
        let place = Place::new("stop");
        let c = Arc::new(Converter::new(tools()));
        let bad = place.0.join("bad.mp4");
        fs::write(&bad, "not a video").unwrap();
        assert_eq!(c.convert(&bad, &ask(Mp4), &place.out(), |_| {}).unwrap_err().error, "This is not a video or audio file, or it is damaged.");
        let long = place.make("long.avi", "-f lavfi -i testsrc2=s=1280x720:r=30:d=60 -c:v mpeg4");
        let (other, out) = (c.clone(), place.out());
        let run = thread::spawn(move || other.convert(&long, &ask(Webm), &out, |_| {}));
        let start = Instant::now();
        while fs::read_dir(place.out()).unwrap().count() == 0 && start.elapsed().as_secs() < 20 {
            thread::sleep(Duration::from_millis(50));
        }
        c.cancel();
        assert!(run.join().unwrap().unwrap_err().cancelled);
        assert_eq!(fs::read_dir(place.out()).unwrap().count(), 0);
    }

    fn ask(format: Format) -> Wanted {
        Wanted { format, quality: Level::Normal, height: None, sound: Level::Normal, fit: None }
    }
    fn bytes(f: &Path) -> u64 {
        f.metadata().unwrap().len()
    }

    #[test]
    fn quality_changes_the_size() {
        let place = Place::new("quality");
        let c = Converter::new(tools());
        // Noise, so that there is something to compress.
        let film = place.make("film.mp4", &format!("{PICTURE} {SOUND} -vf scale=1280:720,noise=alls=25:allf=t,format=yuv420p -c:v libopenh264 -b:v 9M -c:a aac -b:a 256k"));
        for format in [Mp4, Webm] {
            let sizes = [Level::High, Level::Normal, Level::Small].map(|quality| {
                // A picture size that is asked for means copying is not possible.
                bytes(&c.convert(&film, &Wanted { quality, height: Some(480.0), ..ask(format) }, &place.out(), |_| {}).unwrap())
            });
            assert!(sizes[0] > sizes[1] && sizes[1] > sizes[2], "{format:?} {sizes:?}");
        }
        let small = c.convert(&film, &Wanted { quality: Level::Small, ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        assert!(bytes(&small) < bytes(&film) * 8 / 10);
    }

    #[test]
    fn picture_sizes() {
        let place = Place::new("picture");
        let c = Converter::new(tools());
        let wide = place.make("wide.mp4", "-f lavfi -i testsrc2=s=1920x1080:r=25:d=1 -c:v libopenh264 -b:v 4M");
        let tall = place.make("tall.mp4", "-f lavfi -i testsrc2=s=1080x1920:r=25:d=1 -c:v libopenh264 -b:v 4M");
        // As phones save tall videos: a wide picture with a note to turn it.
        let turned = place.0.join("turned.mp4");
        assert!(ffmpeg().args(["-v", "error", "-display_rotation", "90", "-i"]).arg(&wide).args(["-c", "copy"]).arg(&turned).status().unwrap().success());
        for (file, height, w, h) in [(&wide, 720.0, 1280.0, 720.0), (&tall, 720.0, 720.0, 1280.0), (&turned, 720.0, 720.0, 1280.0), (&wide, 480.0, 854.0, 480.0), (&wide, 2160.0, 1920.0, 1080.0)] {
            let made = c.convert(file, &Wanted { height: Some(height), ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
            let s = &c.look(&made).unwrap().streams[0];
            assert_eq!((s.width, s.height), (w, h), "{file:?} to {height}");
        }
    }

    #[test]
    fn sound_quality() {
        let place = Place::new("sound");
        let c = Converter::new(tools());
        let song = place.make("song.wav", "-f lavfi -i anoisesrc=d=5:r=44100 -ac 2");
        for format in [Mp3, M4a] {
            let sizes = [Level::High, Level::Normal, Level::Small].map(|sound| bytes(&c.convert(&song, &Wanted { sound, ..ask(format) }, &place.out(), |_| {}).unwrap()));
            assert!(sizes[0] > sizes[1] && sizes[1] > sizes[2], "{format:?} {sizes:?}");
        }
        // Old phone recordings: one channel, low sample rate.
        let voice = place.make("voice.wav", "-f lavfi -i anoisesrc=d=3:r=8000 -ac 1");
        let clip = place.make("clip.mkv", &format!("{PICTURE} -f lavfi -i anoisesrc=d=3:r=8000 -ac 1 -c:v mpeg4 -c:a pcm_s16le"));
        for (file, format) in [(&voice, Mp3), (&voice, M4a), (&clip, Mp4), (&clip, Webm)] {
            c.convert(file, &Wanted { sound: Level::High, ..ask(format) }, &place.out(), |_| {}).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
        }
    }

    #[test]
    fn fits_in_a_size() {
        let place = Place::new("fit");
        let c = Converter::new(tools());
        let film = place.make("film.mp4", &format!("-f lavfi -i testsrc2=s=1280x720:r=25:d=10 -f lavfi -i anoisesrc=d=10 -vf noise=alls=25:allf=t,format=yuv420p -c:v libopenh264 -b:v 9M -c:a aac"));
        for (format, mb) in [(Mp4, 3.0), (Mp4, 0.6), (Mkv, 1.5), (Webm, 1.0), (Mp3, 0.1), (M4a, 0.1),
            (Hevc, 1.0), (Mov, 1.5), (Avi, 1.5), (Wmv, 1.5), (Gif, 2.0), (Aac, 0.1), (Ogg, 0.1), (Opus, 0.1), (Wma, 0.1)] {
            let made = bytes(&c.convert(&film, &Wanted { fit: Some(mb), ..ask(format) }, &place.out(), |_| {}).unwrap_or_else(|e| panic!("{format:?} {mb}: {}", e.error))) as f64 / 1e6;
            println!("{format:?}: asked {mb}, got {made:.2}");
            assert!(made <= mb && made > mb * 0.5, "{format:?} asked {mb}, got {made}");
        }
        // Small enough already, so it is copied.
        let same = c.convert(&film, &Wanted { fit: Some(100.0), ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        assert!(bytes(&same).abs_diff(bytes(&film)) < 20_000);
        for format in [Mp4, Mp3] {
            assert!(c.convert(&film, &Wanted { fit: Some(0.02), ..ask(format) }, &place.out(), |_| {}).unwrap_err().error.starts_with("This size is too small"));
        }
    }

    #[test]
    fn smaller_with_h265() {
        let place = Place::new("h265");
        let c = Converter::new(tools());
        let film = place.make("film.mp4", "-f lavfi -i mandelbrot=s=1280x720:r=30 -f lavfi -i sine=d=4 -t 4 -c:v libopenh264 -b:v 12M -c:a aac");
        let same = |file: &Path| {
            let out = ffmpeg().args(["-i"]).arg(file).arg("-i").arg(&film).args(["-lavfi", "ssim", "-f", "null", "-"]).output().unwrap();
            let text = String::from_utf8_lossy(&out.stderr).into_owned();
            text.split("All:").nth(1).and_then(|t| t.split(' ').next()).and_then(|t| t.parse::<f64>().ok()).unwrap()
        };
        // The small quality is never copied.
        let h264 = c.convert(&film, &Wanted { quality: Level::Small, ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        let h265 = c.convert(&film, &Wanted { quality: Level::Small, ..ask(Hevc) }, &place.out(), |_| {}).unwrap();
        println!("H.264: {} bytes, {:.4}. H.265: {} bytes, {:.4}", bytes(&h264), same(&h264), bytes(&h265), same(&h265));
        assert!(bytes(&h265) < bytes(&h264) * 7 / 10 && same(&h265) > same(&h264) - 0.01);
        // H.265 that is there already is copied, with the name that Apple's players want.
        let again = c.convert(&h265, &ask(Hevc), &place.out(), |_| {}).unwrap();
        assert!(bytes(&again).abs_diff(bytes(&h265)) < 5_000);
        let out = Command::new(tools().join("ffprobe.exe")).args("-v error -select_streams v -show_entries stream=codec_tag_string -of csv=p=0".split(' ')).arg(&again).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hvc1");
        // Sides that 8 does not go into. The last lines must be the picture's, not the filled up part.
        for (height, w, h) in [(480.0, 854.0, 480.0), (120.0, 214.0, 120.0), (350.0, 622.0, 350.0)] {
            let [a, b] = [Hevc, Mp4].map(|format| c.convert(&film, &Wanted { height: Some(height), quality: Level::High, ..ask(format) }, &place.out(), |_| {}).unwrap());
            let made = c.look(&a).unwrap();
            assert_eq!((made.video().unwrap().width, made.video().unwrap().height), (w, h));
            for edge in ["crop=iw:2:0:ih-2", "crop=2:ih:iw-2:0"] {
                assert!(is(colour_at(&a, 3.0, edge), colour_at(&b, 3.0, edge)), "{height} {edge}");
            }
        }
        let crop = Fix { turns: 1, crop: Some(Crop { x: 0.1, y: 0.13, w: 0.71, h: 0.57 }), ..Fix::default() };
        let [a, b] = [Hevc, Mp4].map(|format| c.look(&c.edit(&film, crop, &ask(format), &place.out(), |_| {}).unwrap()).unwrap());
        let size = |m: &Media| (m.video().unwrap().width, m.video().unwrap().height);
        assert!((size(&a).0 - size(&b).0).abs() <= 2.0 && (size(&a).1 - size(&b).1).abs() <= 2.0, "{:?} and {:?}", size(&a), size(&b));
    }

    #[test]
    fn unusual_sources_to_new_formats() {
        let place = Place::new("odd");
        let c = Converter::new(tools());
        // Few and many samples, one and six channels.
        for (n, sound) in ["-ar 8000 -ac 1", "-ar 96000 -ac 2", "-ar 22050 -ac 2", "-ar 48000 -ac 6"].iter().enumerate() {
            let song = place.make(&format!("song {n}.flac"), &format!("-f lavfi -i sine=d=3:r=96000 {sound}"));
            for format in [Aac, Ogg, Opus, Wma] {
                for level in [Level::High, Level::Small] {
                    let file = c.convert(&song, &Wanted { sound: level, ..ask(format) }, &place.out(), |_| {}).unwrap_or_else(|e| panic!("{sound} {format:?}: {}", e.error));
                    let made = c.look(&file).unwrap();
                    assert!((made.duration - 3.0).abs() < 0.3, "{file:?} lasts {}", made.duration);
                    assert_eq!(made.streams.len(), 1);
                    assert!(loudness(&file, 1.0) > -30.0, "{file:?}");
                }
            }
        }
        // Wide dots and uneven timing.
        let old = place.make("old.mkv", "-f lavfi -i testsrc2=s=720x576:r=25:d=3 -vf select=not(eq(mod(n\\,5)\\,3)),setsar=64/45 -fps_mode vfr -c:v libopenh264");
        for format in [Avi, Wmv, Gif] {
            let made = c.look(&c.convert(&old, &ask(format), &place.out(), |_| {}).unwrap()).unwrap();
            let (w, h) = made.video().unwrap().seen();
            assert!((w - 1024.0).abs() < 3.0 && h == 576.0, "{format:?}: {w} x {h}");
            assert!((made.duration - 3.0).abs() < 0.3, "{format:?} lasts {}", made.duration);
        }
    }

    #[test]
    fn new_formats_on_every_screen() {
        let place = Place::new("screens");
        let c = Converter::new(tools());
        let red = place.make("red.mp4", "-f lavfi -i color=red:s=320x240:r=30:d=2 -f lavfi -i sine=d=2 -c:v libopenh264 -c:a aac");
        let blue = place.make("blue.mkv", "-f lavfi -i color=blue:s=320x240:r=25:d=2 -c:v libopenh264");
        let words = place.0.join("words.srt");
        fs::write(&words, "1\n00:00:00,000 --> 00:00:02,000\nHello\n").unwrap();
        let words = Words { file: Some(words), track: None };
        let mix = Mix { keep: true, volume: 0.5, even: false, music: Some(Music { file: red.clone(), volume: 1.0, repeat: true }) };
        for format in [Hevc, Mov, Avi, Wmv, Gif] {
            let failed = |e: Failure| -> PathBuf { panic!("{format:?}: {}", e.error) };
            // Files of different kinds, and then what came out twice.
            let merged = c.merge(&[red.clone(), blue.clone()], &ask(format), &place.out(), |_| {}).unwrap_or_else(failed);
            let twice = c.merge(&[merged.clone(), merged.clone()], &ask(format), &place.out(), |_| {}).unwrap_or_else(failed);
            assert!(is(colour(&merged, 1.0), RED) && is(colour(&merged, 3.0), BLUE), "{format:?}");
            assert!(is(colour(&twice, 5.0), RED) && is(colour(&twice, 7.0), BLUE), "{format:?}: {:?}", colour(&twice, 5.0));
            assert!((c.look(&twice).unwrap().duration - 8.0).abs() < 0.4);
            let turned = c.edit(&red, Fix { turns: 1, speed: 2.0, ..Fix::default() }, &ask(format), &place.out(), |_| {}).unwrap_or_else(failed);
            let made = c.look(&turned).unwrap();
            assert!(made.video().unwrap().seen() == (240.0, 320.0) && (made.duration - 1.0).abs() < 0.2, "{format:?}");
            c.subtitle(&red, &words, Way::Burn, &ask(format), &place.out(), |_| {}).unwrap_or_else(failed);
            let sound = c.sound(&red, &mix, &ask(format), &place.out(), |_| {});
            let added = c.subtitle(&red, &words, Way::Add, &ask(format), &place.out(), |_| {});
            if format == Gif {
                assert_eq!(sound.unwrap_err().error, "A GIF has no sound. Choose another format.");
            } else {
                assert!(loudness(&sound.unwrap(), 1.0) > -40.0);
            }
            if matches!(format, Hevc | Mov) {
                assert_eq!(c.details(&added.unwrap()).unwrap().subtitles.len(), 1);
            } else {
                assert!(added.unwrap_err().error.starts_with("This format cannot hold subtitles."));
            }
        }
        for format in [Aac, Ogg, Opus, Wma] {
            assert!(loudness(&c.sound(&red, &mix, &ask(format), &place.out(), |_| {}).unwrap(), 1.0) > -40.0, "{format:?}");
            let file = c.merge(&[red.clone(), red.clone()], &ask(format), &place.out(), |_| {}).unwrap();
            assert!((c.look(&file).unwrap().duration - 4.0).abs() < 0.4, "{format:?}");
        }
    }

    /// The brightness of every picture. The test video gets brighter by 2 every picture.
    fn light(file: &Path) -> Vec<u8> {
        let out = ffmpeg().args(["-v", "error", "-i"]).arg(file)
            .args("-map 0:v:0 -vf format=gray,crop=1:1:160:120 -fps_mode passthrough -f rawvideo -".split(' ')).output().unwrap();
        let (out, err) = (out.stdout, String::from_utf8_lossy(&out.stderr).into_owned());
        assert!(!out.is_empty(), "{file:?}: {err}");
        out
    }

    #[test]
    fn cuts_video() {
        let place = Place::new("cut");
        let c = Converter::new(tools());
        // 10 seconds at 10 pictures a second, a full picture every 2 seconds.
        let picture = "-f lavfi -i color=black:s=320x240:r=10:d=10,format=yuv420p,geq=lum=20+N*2:cb=128:cr=128 -f lavfi -i sine=d=10 -g 20 -bf 0";
        let sources = [
            place.make("a.mp4", &format!("{picture} -c:v libopenh264 -b:v 1M -c:a aac")),
            place.make("a.mkv", &format!("{picture} -c:v libopenh264 -b:v 1M -c:a aac")),
            place.make("a.MOV", &format!("{picture} -c:v libopenh264 -b:v 1M -c:a aac")),
            place.make("a.webm", &format!("{picture} -c:v libvpx-vp9 -cpu-used 8 -deadline realtime -c:a libopus")),
            place.make("a.avi", &format!("{picture} -c:v mpeg4 -b:v 1M -sc_threshold 1000000000 -c:a libmp3lame")),
            place.make("a.wmv", &format!("{picture} -c:v wmv2 -b:v 1M -sc_threshold 1000000000 -c:a wmav2")),
            // Pictures that depend on later ones, as most real videos have.
            place.make("b.mp4", &format!("{picture} -c:v mpeg4 -b:v 1M -bf 2 -sc_threshold 1000000000 -c:a aac")),
            place.make("b.mkv", &format!("{picture} -c:v mpeg4 -b:v 1M -bf 2 -sc_threshold 1000000000 -c:a aac")),
            place.make("a.ts", &format!("{picture} -c:v libopenh264 -b:v 1M -c:a aac")),
        ];
        for source in &sources {
            let whole = light(source);
            // The time of the original's picture that looks most like this one.
            let time = |light: u8| (0..whole.len()).min_by_key(|i| whole[*i].abs_diff(light)).unwrap() as f64 / 10.0;
            // Copied from a full picture, about 4 seconds in, and encoded again from anywhere else.
            let full = c.full_picture(source, &c.look(source).unwrap(), 4.9).unwrap();
            assert!((full - 4.0).abs() < 0.15, "{source:?}: {full}");
            for (start, exact) in [(full, false), (5.0, true)] {
                let mut last = None;
                let file = c.cut(source, &Part { start, end: 8.0 }, "cut", &place.out(), |p| last = p.percent).unwrap_or_else(|e| panic!("{source:?}: {}", e.error));
                let made = c.look(&file).unwrap();
                // Which second of the original the part begins and ends with.
                let pictures = light(&file);
                let [from, to] = [pictures[0], pictures[pictures.len() - 1]].map(time);
                println!("{:?} exact {exact}: {:.2} s, from {from:.2} to {to:.2}", file.file_name().unwrap(), made.duration);
                assert!((from - start).abs() < 0.25 && (to - 7.9).abs() < 0.35, "{file:?} is from {from} to {to}");
                // Copying can take a few pictures more, which is much at 10 a second.
                assert!((made.duration - (8.0 - start)).abs() < if exact { 0.1 } else { 0.55 }, "{file:?} lasts {}", made.duration);
                assert_eq!(made.streams.len(), 2);
                assert!(last.is_some());
                if !exact {
                    assert_eq!(codecs(&made), codecs(&c.look(source).unwrap()));
                    assert_eq!(file.extension().unwrap().to_ascii_lowercase(), source.extension().unwrap().to_ascii_lowercase());
                }
            }
        }
        // A kind of file that cannot be written becomes MKV.
        let odd = place.0.join("odd.video");
        fs::copy(&sources[0], &odd).unwrap();
        assert_eq!(c.cut(&odd, &Part { start: 0.0, end: 2.0 }, "cut", &place.out(), |_| {}).unwrap().file_name().unwrap(), "odd cut.mkv");
        assert_eq!(c.cut(&odd, &Part { start: 3.0, end: 3.0 }, "cut", &place.out(), |_| {}).unwrap_err().error, "The end must be after the start.");
        assert!(!fs::read_dir(place.out()).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().contains("unfinished")));
        // Pictures for the cut screen.
        for source in &sources {
            assert!(c.details(source).unwrap().video);
            assert!(c.still(source, 5.0).unwrap().starts_with(&[0xFF, 0xD8]), "{source:?}");
        }
    }

    #[test]
    fn cuts_sound() {
        let place = Place::new("cut sound");
        let c = Converter::new(tools());
        let cover = "-f lavfi -i sine=d=10 -f lavfi -i color=red:s=200x200:r=1:d=1 -map 0 -map 1 -c:v mjpeg -disposition:v attached_pic";
        for (name, args) in [("a.mp3", cover), ("a.m4a", cover), ("a.flac", cover), ("a.wav", "-f lavfi -i sine=d=10"), ("a.opus", "-f lavfi -i sine=d=10 -c:a libopus"), ("a.wma", "-f lavfi -i sine=d=10")] {
            let source = place.make(name, args);
            assert!(!c.details(&source).unwrap().video);
            let file = c.cut(&source, &Part { start: 2.5, end: 6.0 }, "cut", &place.out(), |_| {}).unwrap_or_else(|e| panic!("{name}: {}", e.error));
            let made = c.look(&file).unwrap();
            println!("{:?}: {:.2} s, {:?}", file.file_name().unwrap(), made.duration, codecs(&made));
            assert!((made.duration - 3.5).abs() < 0.15, "{file:?} lasts {}", made.duration);
            assert_eq!(codecs(&made), codecs(&c.look(&source).unwrap()));
            assert_eq!(file.extension(), source.extension());
            // Starts just before the end of a piece of sound, which leaves a tiny first one.
            if name == "a.flac" {
                for n in [1, 5, 14] {
                    let start = (4608.0 * 7.0 - f64::from(n)) / 44_100.0;
                    c.cut(&source, &Part { start, end: 6.0 }, "cut", &place.out(), |_| {}).unwrap();
                }
            }
        }
    }

    /// Colours of the picture in the middle at a time, as red, green and blue.
    fn colour(file: &Path, at: f64) -> [u8; 3] {
        colour_at(file, at, "crop=2:2")
    }
    fn colour_at(file: &Path, at: f64, crop: &str) -> [u8; 3] {
        let out = ffmpeg().args(["-v", "error", "-ss", &at.to_string(), "-i"]).arg(file)
            .args(format!("-map 0:v:0 -frames:v 1 -vf {crop},scale=1:1,format=rgb24 -f rawvideo -").split(' ')).output().unwrap();
        out.stdout[..].try_into().unwrap_or_else(|_| panic!("{file:?} at {at}: {}", String::from_utf8_lossy(&out.stderr)))
    }
    /// How loud a second of the file is, in decibels.
    fn loudness(file: &Path, at: f64) -> f64 {
        let out = ffmpeg().args(["-ss", &at.to_string(), "-t", "0.6", "-i"]).arg(file).args(["-vn", "-af", "volumedetect", "-f", "null", "-"]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        text.split("mean_volume: ").nth(1).and_then(|t| t.split(' ').next()).and_then(|t| t.parse().ok()).unwrap_or(-91.0)
    }
    fn is(found: [u8; 3], wanted: [u8; 3]) -> bool {
        found.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) < 40)
    }
    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    const LIME: [u8; 3] = [0, 255, 0];
    const BLACK: [u8; 3] = [0, 0, 0];

    #[test]
    fn merges_files_of_every_kind() {
        let place = Place::new("merge");
        let c = Converter::new(tools());
        let files = [
            // An apostrophe, a phone video lying down, no sound, sound only, and another rate and shape.
            place.make("it's red.mp4", "-f lavfi -i color=red:s=640x360:r=30:d=2 -f lavfi -i sine=d=2 -c:v libopenh264 -c:a aac"),
            place.make("tall blue.mkv", "-f lavfi -i color=blue:s=360x640:r=25:d=2 -c:v mpeg4 -b:v 1M"),
            place.make("song.mp3", "-f lavfi -i sine=d=2:r=22050 -ac 1"),
            place.make("lime.webm", "-f lavfi -i color=lime:s=320x240:r=60000/1001:d=2 -f lavfi -i sine=d=2 -c:v libvpx-vp9 -cpu-used 8 -deadline realtime -c:a libopus"),
        ];
        for format in [Mp4, Mkv, Webm] {
            let mut last = None;
            let file = c.merge(&files, &ask(format), &place.out(), |p| last = p.percent).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
            let made = c.look(&file).unwrap();
            assert_eq!(file.file_stem().unwrap(), "it's red merged");
            assert!((made.duration - 8.0).abs() < 0.2 && last.unwrap() > 90.0, "{format:?} lasts {}", made.duration);
            assert_eq!((made.streams.len(), made.streams[0].width, made.streams[0].height), (2, 640.0, 360.0));
            for (at, wanted) in [(1.0, RED), (3.0, BLUE), (5.0, BLACK), (7.0, LIME)] {
                assert!(is(colour(&file, at), wanted), "{format:?} at {at}: {:?}", colour(&file, at));
            }
            for (at, sound) in [(1.0, true), (3.0, false), (5.0, true), (7.0, true)] {
                assert_eq!(loudness(&file, at) > -40.0, sound, "{format:?} at {at}: {}", loudness(&file, at));
            }
            // As loud as before, although it had one channel.
            assert!((loudness(&file, 1.0) - loudness(&files[0], 1.0)).abs() < 1.5, "{format:?}: {}", loudness(&file, 1.0));
        }
        // The other way round, and smaller.
        let back: Vec<_> = files.iter().rev().cloned().collect();
        let file = c.merge(&back, &Wanted { height: Some(240.0), ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        assert!(is(colour(&file, 1.0), LIME) && is(colour(&file, 7.0), RED));
        let made = c.look(&file).unwrap();
        // Two pictures are equally large, so the first of them decides the shape: the tall one.
        assert_eq!((made.streams[0].width, made.streams[0].height), (240.0, 426.0));
        // A size limit.
        let file = c.merge(&files, &Wanted { fit: Some(0.2), ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        assert!(bytes(&file) <= 200_000);

        let error = |files: &[PathBuf], format| c.merge(files, &ask(format), &place.out(), |_| {}).unwrap_err().error;
        assert_eq!(error(&files, Mp3), "One of these files has no sound.");
        assert_eq!(error(&[files[2].clone(), files[2].clone()], Mp4), "None of these files has video. Choose an audio format.");
        assert_eq!(error(&files[..1], Mp4), "Merging needs at least two files.");
        for format in [Mp3, M4a, Wav, Flac] {
            let file = c.merge(&[files[0].clone(), files[2].clone(), files[3].clone()], &ask(format), &place.out(), |_| {}).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
            let made = c.look(&file).unwrap();
            assert!((made.duration - 6.0).abs() < 0.2 && made.streams.len() == 1, "{format:?} lasts {}", made.duration);
        }
        assert!(!fs::read_dir(place.out()).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().contains("unfinished")));
    }

    #[test]
    fn makes_a_movie_from_parts() {
        let place = Place::new("movie");
        let c = Converter::new(tools());
        // Red, then blue from second 4. Few full pictures, so that parts begin between them.
        let one = place.make("it's one.mp4", "-f lavfi -i color=red:s=640x360:r=30:d=4 -f lavfi -i color=blue:s=640x360:r=30:d=4 -f lavfi -i sine=d=8 -filter_complex [0][1]concat=n=2[v] -map [v] -map 2 -c:v libopenh264 -g 250 -c:a aac");
        let ts = place.make("tv.ts", "-f lavfi -i color=red:s=640x360:r=30:d=4 -f lavfi -i color=blue:s=640x360:r=30:d=4 -f lavfi -i sine=d=8 -filter_complex [0][1]concat=n=2[v] -map [v] -map 2 -c:v libopenh264 -g 90 -c:a aac");
        // Larger, tall, silent, and lime only between 2 and 4.
        let two = place.make("اثنان.mkv", "-f lavfi -i color=black:s=720x1280:r=25:d=2 -f lavfi -i color=lime:s=720x1280:r=25:d=2 -f lavfi -i color=black:s=720x1280:r=25:d=2 -filter_complex [0][1][2]concat=n=3 -c:v libopenh264 -g 250");
        let piece = |path: &Path, start: f64, end: f64| Piece { path: Some(path.into()), part: Part { start, end }, ..Piece::default() };
        for one in [&one, &ts] {
            for format in [Mp4, Webm, Mkv, Avi] {
                // Video 2 covers the first one from 3 to 5.
                let pieces = [piece(one, 0.0, 3.0), piece(&two, 2.0, 4.0), piece(one, 5.0, 8.0)];
                let mut last = None;
                let file = c.movie(&pieces, &[], &[], &ask(format), &place.out(), |p| last = p.percent).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
                let made = c.look(&file).unwrap();
                assert!((made.duration - 8.0).abs() < 0.15 && last.unwrap() > 90.0, "{format:?} lasts {}", made.duration);
                assert_eq!((made.streams[0].width, made.streams[0].height, made.streams.len()), (640.0, 360.0, 2));
                for (at, wanted) in [(0.1, RED), (2.85, RED), (3.1, LIME), (4.85, LIME), (5.1, BLUE), (7.8, BLUE)] {
                    // Jumping to the very beginning of an AVI shows grey, whatever is in it.
                    if format == Avi && at < 0.5 {
                        continue;
                    }
                    assert!(is(colour(&file, at), wanted), "{one:?} {format:?} at {at}: {:?}", colour(&file, at));
                }
                for (at, sound) in [(1.5, true), (4.0, false), (6.5, true)] {
                    assert_eq!(loudness(&file, at) > -40.0, sound, "{format:?} at {at}: {}", loudness(&file, at));
                }
            }
        }
        // Pushed later instead, with a size limit.
        let pieces = [piece(&one, 0.0, 3.0), piece(&two, 2.0, 4.0), piece(&one, 3.0, 8.0)];
        let file = c.movie(&pieces, &[], &[], &Wanted { fit: Some(0.3), ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        assert!(bytes(&file) <= 300_000 && (c.look(&file).unwrap().duration - 10.0).abs() < 0.15);
        assert!(is(colour(&file, 5.5), RED) && is(colour(&file, 6.5), BLUE));
        assert!(file.file_stem().unwrap().to_string_lossy().starts_with("it's one movie"));
        // Many short parts stay in step: every second one is blue.
        let pieces: Vec<_> = (0..150).map(|i| if i % 2 == 0 { piece(&one, 1.0, 1.5) } else { piece(&one, 6.0, 6.5) }).collect();
        let file = c.movie(&pieces, &[], &[], &ask(Mp4), &place.out(), |_| {}).unwrap();
        for (at, wanted) in [(0.25, RED), (0.75, BLUE), (10.25, RED), (74.25, RED), (74.75, BLUE)] {
            assert!(is(colour(&file, at), wanted), "at {at}: {:?}", colour(&file, at));
        }
        // Only sound.
        let file = c.movie(&[piece(&one, 1.0, 3.0), piece(&ts, 5.0, 6.0)], &[], &[], &ask(Mp3), &place.out(), |_| {}).unwrap();
        assert!((c.look(&file).unwrap().duration - 3.0).abs() < 0.1);
        let error = |pieces: &[Piece], format| c.movie(pieces, &[], &[], &ask(format), &place.out(), |_| {}).unwrap_err().error;
        assert_eq!(error(&[piece(&one, 3.0, 3.0)], Mp4), "The end must be after the start.");
        assert_eq!(error(&[], Mp4), "The movie has no parts.");
        assert_eq!(error(&[piece(&two, 0.0, 1.0)], Mp3), "One of these files has no sound.");
    }

    #[test]
    fn puts_things_on_top_of_a_movie() {
        let place = Place::new("tops");
        let c = Converter::new(tools());
        let film = place.make("film.mp4", "-f lavfi -i color=blue:s=640x360:r=30:d=8 -c:v libopenh264 -g 250");
        // Lime from second 3, with a sound.
        let small = place.make("صغير.mp4", "-f lavfi -i color=black:s=320x320:r=25:d=3 -f lavfi -i color=lime:s=320x320:r=25:d=4 -f lavfi -i sine=d=7 -filter_complex [0][1]concat=n=2[v] -map [v] -map 2 -c:v libopenh264 -g 250 -c:a aac");
        // The right half can be seen through.
        let logo = place.make("logo.png", "-f lavfi -i color=red:s=50x100,format=rgba,pad=100:100:0:0:black@0 -frames:v 1 -update 1");
        assert_eq!(c.picture(&logo).unwrap(), (100.0, 100.0));
        assert!(c.picture(&place.make("song.mp3", SOUND)).is_err());
        let piece = |path: Option<&Path>, start: f64, end: f64| Piece { path: path.map(Into::into), part: Part { start, end }, ..Piece::default() };
        // Two black seconds between two parts of the film.
        let pieces = [piece(Some(&film), 0.0, 3.0), piece(None, 0.0, 2.0), piece(Some(&film), 3.0, 8.0)];
        let top = |path: Option<&Path>, from: f64, to: f64, left: f64| Top {
            path: path.map(Into::into), png: vec![], from, to, left, top: 0.5, width: 0.2, height: 0.2 * 16.0 / 9.0, start: None, sound: false,
        };
        let tops = [
            top(Some(&logo), 0.0, 10.0, 0.0),
            Top { start: Some(3.0), sound: true, ..top(Some(&small), 6.0, 8.0, 0.75) },
            Top { png: fs::read(&logo).unwrap(), ..top(None, 3.0, 5.0, 0.4) },
        ];
        // The middle of the logo's left and right half, of the small video, and of the text.
        let seen = |file: &Path, at: f64| [32, 96, 544, 288].map(|x| colour_at(file, at, &format!("crop=2:2:{x}:230")));
        for format in [Mp4, Webm, Mkv, Hevc] {
            let file = c.movie(&pieces, &tops, &[], &ask(format), &place.out(), |_| {}).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
            let made = c.look(&file).unwrap();
            assert!((made.duration - 10.0).abs() < 0.15 && made.streams.len() == 2, "{format:?} lasts {}", made.duration);
            for (at, wanted) in [
                (1.0, [RED, BLUE, BLUE, BLUE]), (3.2, [RED, BLACK, BLACK, RED]), (4.8, [RED, BLACK, BLACK, RED]), (5.8, [RED, BLUE, BLUE, BLUE]),
                (6.2, [RED, BLUE, LIME, BLUE]), (7.8, [RED, BLUE, LIME, BLUE]), (8.2, [RED, BLUE, BLUE, BLUE]), (9.7, [RED, BLUE, BLUE, BLUE]),
            ] {
                let found = seen(&file, at);
                assert!(found.iter().zip(wanted).all(|(f, w)| is(*f, w)), "{format:?} at {at}: {found:?}");
            }
            for (at, sound) in [(1.0, false), (6.7, true), (8.5, false)] {
                assert_eq!(loudness(&file, at) > -40.0, sound, "{format:?} at {at}: {}", loudness(&file, at));
            }
        }
        // Without its sound, nothing is heard at all.
        let quiet = [tops[0].clone(), Top { sound: false, ..tops[1].clone() }];
        assert_eq!(c.look(&c.movie(&pieces, &quiet, &[], &ask(Mp4), &place.out(), |_| {}).unwrap()).unwrap().streams.len(), 1);
        let gif = c.movie(&pieces, &tops, &[], &ask(Gif), &place.out(), |_| {}).unwrap();
        assert!(is(seen(&gif, 7.0)[2], LIME));
        // Smaller, in a movie that has its own sound.
        let own = [piece(Some(&small), 0.0, 5.0), piece(None, 0.0, 2.0)];
        let over = [Top { start: Some(3.0), sound: true, ..top(Some(&small), 5.2, 7.0, 0.0) }];
        let file = c.movie(&own, &over, &[], &Wanted { height: Some(160.0), ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        assert!(loudness(&file, 1.0) > -40.0 && loudness(&file, 6.0) > -40.0);
        // For sound alone, the black part and what is on top are left out.
        let file = c.movie(&own, &tops, &[], &ask(Mp3), &place.out(), |_| {}).unwrap();
        assert!((c.look(&file).unwrap().duration - 5.0).abs() < 0.1);
    }

    /// Red for 4 seconds with a tone of 440 Hz, then blue with 2000 Hz. It says what its colours mean, as cameras do.
    fn two_halves(place: &Place, name: &str) -> PathBuf {
        place.make(name, "-f lavfi -i color=red:s=640x360:r=30:d=4 -f lavfi -i color=blue:s=640x360:r=30:d=4 -f lavfi -i sine=f=440:d=4 -f lavfi -i sine=f=2000:d=4 -filter_complex [0][1]concat=n=2,scale=out_color_matrix=bt709,format=yuv420p,setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709[v];[2][3]concat=n=2:v=0:a=1[a] -map [v] -map [a] -c:v libopenh264 -b:v 3M -g 250 -c:a aac")
    }
    fn film(path: &Path, start: f64, end: f64) -> Piece {
        Piece { path: Some(path.into()), part: Part { start, end }, ..Piece::default() }
    }

    /// Every picture has its own grey: 20, 22, 24 and so on, 25 each second, and a red square at the left.
    fn counted(place: &Place, name: &str, more: &str) -> PathBuf {
        place.make(name, &format!("-f lavfi -i color=black:s=640x360:r=25:d=4,format=yuv420p,geq=lum=20+N*2:cb=128:cr=128,drawbox=0:0:100:360:red:fill {more}"))
    }
    fn grey(file: &Path) -> f64 {
        let out = ffmpeg().args(["-v", "error", "-i"]).arg(file).args(["-vf", "crop=200:200:300:80,scale=1:1:flags=area,format=gray", "-f", "rawvideo", "-"]).output().unwrap().stdout;
        f64::from(out[0])
    }

    #[test]
    fn saves_a_picture() {
        let place = Place::new("saved picture");
        let c = Converter::new(tools());
        // What a picture with this number looks like: 16 is black and 235 white.
        let wanted = |n: f64| (20.0 + n * 2.0 - 16.0) * 255.0 / 219.0;
        for (name, more) in [("عد it's one.mkv", "-c:v ffv1"), ("one.mp4", "-c:v libopenh264 -b:v 8M -g 100"), ("one.ts", "-c:v libopenh264 -b:v 8M -g 50"), ("one.mpg", "-c:v mpeg2video -q:v 1 -g 12"), ("one.webm", "-c:v libvpx-vp9 -crf 5 -b:v 0 -cpu-used 8 -g 100")] {
            let one = counted(&place, name, more);
            // In the middle of a picture, exactly at its start, at the first and after the last.
            for (at, n) in [(1.02, 25.0), (1.04, 26.0), (1.0799, 26.0), (1.0785, 26.0), (1.1185, 27.0), (0.0, 0.0), (3.97, 99.0), (4.0, 99.0)] {
                let file = c.save_picture(&one, at, &place.out()).unwrap_or_else(|e| panic!("{name} at {at}: {}", e.error));
                assert!((grey(&file) - wanted(n)).abs() < 2.2, "{name} at {at}: {} instead of {}", grey(&file), wanted(n));
            }
        }
        let name = |f: &Path| f.file_name().unwrap().to_string_lossy().into_owned();
        assert!(place.out().join("عد it's one picture.png").exists() && place.out().join("عد it's one picture (2).png").exists());
        // In full size and the right shape, with the colours that players show.
        let wide = place.make("wide.mp4", "-f lavfi -i color=0xe62814:s=1440x1080:r=25:d=2,setsar=4/3 -vf scale=out_color_matrix=bt709,format=yuv420p -c:v libopenh264 -b:v 4M");
        let file = c.save_picture(&wide, 1.0, &place.out()).unwrap();
        assert_eq!(c.picture(&file).unwrap(), (1920.0, 1080.0));
        assert!(colour(&file, 0.0).iter().zip([230, 40, 20]).all(|(a, b)| a.abs_diff(b) < 6), "{:?}", colour(&file, 0.0));
        // A video whose sound is longer, and a file without a picture.
        let long = place.make("long.mkv", "-f lavfi -i color=lime:s=320x240:r=30:d=2 -f lavfi -i sine=d=9 -c:v libopenh264 -c:a aac");
        assert!(is(colour(&c.save_picture(&long, 8.5, &place.out()).unwrap(), 0.0), LIME));
        // Then it is the last one. Also one that is seen for long in the middle of a file.
        let last = counted(&place, "last.mp4", "-f lavfi -i sine=d=30 -map 0 -map 1 -c:v libopenh264 -b:v 8M -g 100 -c:a aac");
        let hole = place.make("hole.mkv", "-f lavfi -i color=black:s=640x360:r=25:d=40,format=yuv420p,geq=lum=20+N/10:cb=128:cr=128,select='lt(n\\,50)+gt(n\\,900)' -fps_mode passthrough -c:v ffv1");
        for (file, at, n) in [(&last, 4.5, 99.0), (&last, 29.9, 99.0), (&hole, 20.0, 2.0), (&hole, 35.9, 2.0), (&hole, 37.0, 46.0)] {
            let saved = c.save_picture(file, at, &place.out()).unwrap_or_else(|e| panic!("{file:?} at {at}: {}", e.error));
            assert!((grey(&saved) - wanted(n)).abs() < 2.5, "{file:?} at {at}: {} instead of {}", grey(&saved), wanted(n));
        }
        let tone = place.make("tone.mp3", "-f lavfi -i sine=d=2");
        assert_eq!(c.save_picture(&tone, 1.0, &place.out()).unwrap_err().error, "There is no picture here.");
        assert_eq!(c.save_picture(&wide, 1.0, &place.0.join("gone")).unwrap_err().error, "The picture could not be saved in this folder.");

        // Of a movie: blue comes up over red by a quarter, in another shape, with a green picture in the corner.
        let one = two_halves(&place, "halves.mp4");
        let layer = |moment: f64, light: f64, piece: Piece| Layer { piece, moment, light };
        let top = |start: Option<f64>, path: &Path, left: f64| Top { path: Some(path.into()), png: vec![], from: 0.0, to: 1.0, left, top: 0.0, width: 0.25, height: 0.25, start, sound: false };
        let green = place.make("green.png", "-f lavfi -i color=lime:s=90x90 -frames:v 1 -update 1");
        let file = c.save_movie_picture(&[layer(1.0, 1.0, film(&one, 0.0, 2.0)), layer(6.0, 0.25, film(&one, 5.0, 8.0))], &[top(None, &green, 0.0), top(Some(6.0), &one, 0.75)], (640, 480), &one, &place.out()).unwrap();
        assert_eq!((c.picture(&file).unwrap(), name(&file).as_str()), ((640.0, 480.0), "halves picture.png"));
        let at = |crop: &str| colour_at(&file, 0.0, &format!("crop={crop}"));
        let middle = at("40:40:300:220");
        assert!(middle[0].abs_diff(191) < 8 && middle[1] < 8 && middle[2].abs_diff(64) < 8, "{middle:?}");
        assert!(is(at("40:40:40:40"), LIME) && is(at("40:40:560:40"), BLUE) && is(at("40:20:300:10"), [0, 0, 0]));
        // With changed colours, and a black part with something on it.
        let dark = c.save_movie_picture(&[layer(1.0, 1.0, Piece { color: -100.0, ..film(&one, 0.0, 2.0) })], &[], (640, 360), &one, &place.out()).unwrap();
        let [r, g, b] = colour(&dark, 0.0);
        assert!(r.abs_diff(54) < 6 && g.abs_diff(54) < 6 && b.abs_diff(54) < 6, "{r} {g} {b}");
        let black = c.save_movie_picture(&[layer(0.0, 1.0, Piece::default())], &[top(None, &green, 0.0)], (640, 360), &one, &place.out()).unwrap();
        assert!(is(colour_at(&black, 0.0, "crop=40:40:300:200"), [0, 0, 0]) && is(colour_at(&black, 0.0, "crop=40:40:40:20"), LIME));
        assert!(!fs::read_dir(place.out()).unwrap().flatten().any(|f| f.file_name().to_string_lossy().contains("unfinished")));
    }

    #[test]
    fn equal_parts_lose_nothing() {
        let place = Place::new("equal");
        let c = Converter::new(tools());
        for (name, more) in [("one.mp4", "-c:v libopenh264 -b:v 8M -g 30"), ("one.mkv", "-c:v libopenh264 -b:v 8M -g 100"), ("one.webm", "-c:v libvpx-vp9 -crf 10 -b:v 0 -cpu-used 8 -g 40")] {
            let one = counted(&place, name, more);
            let mut shown = vec![];
            for i in 0..3 {
                let file = c.cut(&one, &Part { start: 4.0 / 3.0 * f64::from(i), end: 4.0 / 3.0 * f64::from(i + 1) }, &format!("part {}", i + 1), &place.out(), |_| {}).unwrap();
                assert!(file.file_name().unwrap().to_string_lossy().starts_with(&format!("one part {}", i + 1)));
                let out = ffmpeg().args(["-v", "error", "-i"]).arg(&file).args(["-vf", "crop=200:200:300:80,scale=1:1:flags=area,format=gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"]).output().unwrap().stdout;
                shown.extend(out);
            }
            // 100 pictures, each brighter than the one before: none is missing and none comes twice.
            let steps: Vec<_> = shown.windows(2).map(|w| i32::from(w[1]) - i32::from(w[0])).collect();
            assert!(shown.len() == 100 && steps.iter().all(|s| (1..=4).contains(s)), "{name}: {} {steps:?}", shown.len());
        }
    }

    #[test]
    fn changes_the_colours_of_a_part() {
        let place = Place::new("colours");
        let c = Converter::new(tools());
        // One in the middle and one so strong that parts of it are cut off. The second says what its colours mean.
        for brown in [
            place.make("brown.mp4", "-f lavfi -i color=0x8c6450:s=640x360:r=30:d=3 -c:v libopenh264 -b:v 3M"),
            place.make("red.mp4", "-f lavfi -i color=0xe62814:s=1280x720:r=30:d=3 -vf scale=out_color_matrix=bt709,format=yuv420p,setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709 -c:v libopenh264 -b:v 3M"),
        ] {
        let start = colour(&brown, 1.0).map(f64::from);
        // The same as the page does: CSS brightness, contrast and saturate.
        let page = |bright: f64, contrast: f64, color: f64| {
            let (b, k, s) = (1.0 + bright / 150.0, 1.0 + contrast / 150.0, 1.0 + color / 100.0);
            let all = start.map(|n| ((n * b).min(255.0) - 127.5) * k + 127.5);
            let all = all.map(|n| n.clamp(0.0, 255.0));
            let grey = 0.213 * all[0] + 0.715 * all[1] + 0.072 * all[2];
            all.map(|n| (grey + (n - grey) * s).clamp(0.0, 255.0))
        };
        for (bright, contrast, color) in [(50.0, 0.0, 0.0), (-50.0, 0.0, 0.0), (0.0, 60.0, 0.0), (0.0, -60.0, 0.0), (0.0, 0.0, -100.0), (0.0, 0.0, 60.0), (30.0, 40.0, -30.0)] {
            // The part after it stays as it is.
            let parts = [Piece { bright, contrast, color, ..film(&brown, 0.0, 2.0) }, film(&brown, 0.0, 1.0)];
            let file = c.movie(&parts, &[], &[], &ask(Mp4), &place.out(), |_| {}).unwrap();
            let (found, wanted) = (colour(&file, 1.0), page(bright, contrast, color));
            assert!(found.iter().zip(wanted).all(|(f, w)| (f64::from(*f) - w).abs() < 8.0), "{bright} {contrast} {color}: {found:?} instead of {wanted:?}");
            assert!(colour(&file, 2.5).iter().zip(start).all(|(f, w)| (f64::from(*f) - w).abs() < 4.0));
        }
        }
    }

    #[test]
    fn fades_between_parts() {
        let place = Place::new("fades");
        let c = Converter::new(tools());
        let one = two_halves(&place, "it's one.mp4");
        let fade = |black: bool, lasts: f64| Some(Fade { black, lasts });
        let near = |f: [u8; 3], w: [i32; 3]| f.iter().zip(w).all(|(f, w)| (i32::from(*f) - w).abs() < 28);
        for format in [Mp4, Webm, Avi] {
            // Red goes over into blue from 1.9 on, for half of its own length at most, and blue into red through black around 4.9.
            let parts = [film(&one, 0.0, 1.9), Piece { fade: fade(false, 1.8), ..film(&one, 5.0, 8.0) }, Piece { fade: fade(true, 1.0), ..film(&one, 1.0, 3.0) }];
            let file = c.movie(&parts, &[], &[], &ask(format), &place.out(), |_| {}).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
            assert!((c.look(&file).unwrap().duration - 6.9).abs() < 0.12, "{format:?} lasts {}", c.look(&file).unwrap().duration);
            for (at, wanted) in [(1.7, [255, 0, 0]), (2.37, [128, 0, 128]), (3.0, [0, 0, 255]), (3.8, [0, 0, 255]), (4.3, [0, 0, 255]), (4.65, [0, 0, 128]), (4.9, [0, 0, 0]), (5.15, [128, 0, 0]), (5.6, [255, 0, 0])] {
                assert!(near(colour(&file, at), wanted), "{format:?} at {at}: {:?} instead of {wanted:?}", colour(&file, at));
            }
            // The sounds go over too: 440 gets quiet and 2000 loud.
            assert!(tone(&file, 1.0, 440) - tone(&file, 2.0, 440) > 3.0 && tone(&file, 3.8, 440) < -45.0);
            assert!(tone(&file, 1.0, 2000) < -45.0 && tone(&file, 2.0, 2000) > -40.0 && tone(&file, 3.2, 2000) > tone(&file, 2.0, 2000) + 3.0);
        }
        // At the end of its file, the last picture stays. Many in a row stay in step, and so does what lies on top.
        let mut parts = vec![Piece { fade: fade(false, 1.0), ..film(&one, 1.0, 3.0) }];
        for i in 0..12 {
            parts.push(Piece { fade: fade(i % 3 == 2, 0.5), ..if i % 2 == 0 { film(&one, 6.0, 8.0) } else { film(&one, 1.0, 3.0) } });
        }
        parts.push(Piece { fade: fade(false, 1.0), part: Part { start: 0.0, end: 2.0 }, ..Piece::default() });
        let file = c.movie(&parts, &[], &[], &ask(Mp4), &place.out(), |_| {}).unwrap();
        assert!((c.look(&file).unwrap().duration - 28.0).abs() < 0.12);
        assert!(near(colour(&file, 0.5), [128, 0, 0]) && near(colour(&file, 26.5), [128, 0, 0]) && near(colour(&file, 27.5), [0, 0, 0]));
        for i in 0..13 {
            let wanted = if i % 2 == 0 { RED } else { BLUE };
            assert!(is(colour(&file, i as f64 * 2.0 + 1.2), wanted), "part {i}: {:?}", colour(&file, i as f64 * 2.0 + 1.2));
        }
        // Just before and after a border: nothing has come early.
        assert!(is(colour(&file, 21.9), RED) && !is(colour(&file, 22.25), RED) && is(colour(&file, 22.6), BLUE));
        let file = c.movie(&parts[..4], &[], &[], &ask(Mp3), &place.out(), |_| {}).unwrap();
        assert!((c.look(&file).unwrap().duration - 8.0).abs() < 0.1 && tone(&file, 3.0, 2000) > -40.0 && tone(&file, 3.0, 440) < -45.0);
    }

    #[test]
    fn plays_backwards_and_stands_still() {
        let place = Place::new("back");
        let c = Converter::new(tools());
        let one = two_halves(&place, "عكس one.mp4");
        // From an old recording that does not begin at 0, with 25 pictures a second.
        let ts = place.make("tv.ts", "-f lavfi -i color=red:s=640x360:r=25:d=4 -f lavfi -i color=blue:s=640x360:r=25:d=4 -f lavfi -i sine=f=440:d=4 -f lavfi -i sine=f=2000:d=4 -filter_complex [0][1]concat=n=2[v];[2][3]concat=n=2:v=0:a=1[a] -map [v] -map [a] -c:v libopenh264 -g 90 -c:a aac");
        let temporary = || fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().starts_with(&format!("MMBasicStudio {} ", std::process::id())) && f.path().extension().is_some_and(|e| e == "m4v")).count();
        for (one, format) in [(&one, Mp4), (&one, Webm), (&ts, Mp4)] {
            // Blue, and red from second 2. Then red stands still for 2 seconds, and goes on with blue.
            let parts = [Piece { reverse: true, ..film(one, 1.0, 6.0) }, Piece { still: Some(1.0), ..film(one, 0.0, 2.0) }, film(one, 5.0, 7.0)];
            let mut shown = vec![];
            let file = c.movie(&parts, &[], &[], &ask(format), &place.out(), |p| shown.extend(p.percent)).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
            assert!((c.look(&file).unwrap().duration - 9.0).abs() < 0.12);
            // It goes back once if the card is busy with another test and the last step begins again without it.
            assert!(shown.windows(2).filter(|w| w[0] > w[1]).count() <= 1 && shown.last().unwrap() > &90.0, "{shown:?}");
            for (at, wanted) in [(0.1, BLUE), (1.85, BLUE), (2.15, RED), (4.9, RED), (5.1, RED), (6.9, RED), (7.1, BLUE), (8.8, BLUE)] {
                assert!(is(colour(&file, at), wanted), "{one:?} {format:?} at {at}: {:?}", colour(&file, at));
            }
            // The same red and blue as beside it, and not only about the same.
            let (a, b) = (colour(&file, 1.0), colour(&file, 8.0));
            assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 5), "{a:?} {b:?}");
            for (at, hz, heard) in [(0.5, 2000, true), (0.5, 440, false), (3.0, 440, true), (3.0, 2000, false), (5.6, 440, false), (7.6, 2000, true)] {
                assert_eq!(tone(&file, at, hz) > -40.0, heard, "{format:?} {hz} at {at}: {}", tone(&file, at, hz));
            }
        }
        // A picture at the very end, and a part longer than its picture.
        let long = place.make("long.mkv", "-f lavfi -i color=lime:s=320x240:r=30:d=3 -f lavfi -i sine=d=6 -c:v libopenh264 -c:a aac");
        let file = c.movie(&[Piece { still: Some(3.0), ..film(&long, 0.0, 1.0) }, Piece { reverse: true, ..film(&long, 0.0, 6.0) }], &[], &[], &ask(Mp4), &place.out(), |_| {}).unwrap();
        assert!(is(colour(&file, 0.5), LIME) && is(colour(&file, 1.5), LIME) && is(colour(&file, 6.8), LIME));
        // Just before the end of an old file, where there is nothing to start from.
        let old = place.make("old.mpg", "-f lavfi -i color=lime:s=640x360:r=30:d=8 -f lavfi -i sine=d=8 -c:v mpeg2video -c:a mp2");
        assert!(c.still(&old, 7.85).unwrap().len() > 500);
        // For sound alone, a still picture is left out.
        let file = c.movie(&[Piece { reverse: true, ..film(&one, 1.0, 6.0) }, Piece { still: Some(1.0), ..film(&one, 0.0, 2.0) }], &[], &[], &ask(Mp3), &place.out(), |_| {}).unwrap();
        assert!((c.look(&file).unwrap().duration - 5.0).abs() < 0.1 && tone(&file, 0.5, 2000) > -40.0 && tone(&file, 3.0, 440) > -40.0);
        // Another test may have some too, but not for ever.
        let begun = Instant::now();
        while temporary() > 0 {
            assert!(begun.elapsed() < Duration::from_secs(90), "files were left");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn takes_out_shaking_and_noise() {
        let place = Place::new("calm");
        let c = Converter::new(tools());
        // A picture with something to hold on to, seen through a camera that shakes by up to 14 dots.
        let scene = place.make("scene.png", "-f lavfi -i color=gray:s=60x40,noise=alls=100:all_seed=5,scale=900:600:flags=bicubic -frames:v 1 -update 1");
        let made = ffmpeg().args(["-v", "error", "-loop", "1", "-framerate", "30", "-t", "4", "-i"]).arg(&scene)
            .args(["-vf", "crop=640:360:x='130+7*sin(n*1.1)+7*sin(n*2.3)':y='120+6*sin(n*1.7)+6*cos(n*0.9)',format=yuv420p", "-c:v", "libopenh264", "-b:v", "8M"]).arg(place.0.join("shaky.mp4")).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let shaky = place.0.join("shaky.mp4");
        // How different each picture is from the one before, on average.
        let moving = |file: &Path| {
            let out = ffmpeg().args(["-v", "error", "-ss", "1", "-t", "2", "-i"]).arg(file).args(["-vf", "scale=320:180,format=gray", "-f", "rawvideo", "-"]).output().unwrap().stdout;
            let all: Vec<_> = out.chunks_exact(320 * 180).collect();
            all.windows(2).map(|w| w[0].iter().zip(w[1]).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>()).sum::<f64>() / (all.len() as f64 - 1.0) / 57_600.0
        };
        let plain = c.movie(&[film(&shaky, 0.0, 4.0)], &[], &[], &ask(Mp4), &place.out(), |_| {}).unwrap();
        let calm = c.movie(&[Piece { steady: true, ..film(&shaky, 0.0, 4.0) }], &[], &[], &ask(Mp4), &place.out(), |_| {}).unwrap();
        assert!((c.look(&calm).unwrap().duration - 4.0).abs() < 0.1);
        assert!(moving(&calm) < moving(&plain) * 0.3, "{} from {}", moving(&calm), moving(&plain));
        // Backwards too, and a part where nothing can be seen stays as it is.
        let back = c.movie(&[Piece { steady: true, reverse: true, ..film(&shaky, 0.0, 4.0) }], &[], &[], &ask(Mp4), &place.out(), |_| {}).unwrap();
        assert!(moving(&back) < moving(&plain) * 0.3);
        let one = two_halves(&place, "one.mp4");
        let file = c.movie(&[Piece { steady: true, ..film(&one, 2.0, 6.0) }], &[], &[], &ask(Mp4), &place.out(), |_| {}).unwrap();
        assert!(is(colour(&file, 1.8), RED) && is(colour(&file, 2.2), BLUE) && tone(&file, 0.5, 440) > -40.0 && tone(&file, 3.0, 2000) > -40.0);

        // Noise on a picture that stands still. Without it, the picture is closer to the one it was made from.
        let plain_scene = place.make("plain.mkv", "-f lavfi -i color=gray:s=30x17,noise=alls=60:all_seed=5,scale=640:360:flags=bicubic,setsar=1,loop=loop=-1:size=1 -t 2 -c:v ffv1");
        let noisy = place.0.join("noisy.mkv");
        assert!(ffmpeg().args(["-v", "error", "-i"]).arg(&plain_scene).args(["-vf", "noise=alls=30:allf=t", "-c:v", "ffv1"]).arg(&noisy).status().unwrap().success());
        let picture = |file: &Path| ffmpeg().args(["-v", "error", "-ss", "1", "-i"]).arg(file).args(["-vf", "format=gray", "-frames:v", "1", "-f", "rawvideo", "-"]).output().unwrap().stdout;
        let wrong = |clean: bool| {
            let file = c.movie(&[Piece { clean, ..film(&noisy, 0.0, 2.0) }], &[], &[], &Wanted { quality: Level::High, ..ask(Webm) }, &place.out(), |_| {}).unwrap();
            picture(&file).iter().zip(picture(&plain_scene)).map(|(a, b)| f64::from(a.abs_diff(b)).powi(2)).sum::<f64>()
        };
        let (plain, clean) = (wrong(false), wrong(true));
        assert!(plain > 0.0 && clean < plain * 0.6, "{clean} from {plain}");

        // It can be stopped while a part is made ready, and leaves nothing.
        let c = Arc::new(c);
        let other = c.clone();
        let (file, out) = (shaky.clone(), place.out());
        let before = fs::read_dir(&out).unwrap().count();
        let run = thread::spawn(move || other.movie(&vec![Piece { steady: true, ..film(&file, 0.0, 4.0) }; 6], &[], &[], &ask(Mp4), &out, |_| {}));
        thread::sleep(Duration::from_millis(1500));
        c.cancel();
        assert!(run.join().unwrap().unwrap_err().cancelled);
        assert_eq!(fs::read_dir(place.out()).unwrap().count(), before);
    }

    #[test]
    fn plays_sounds_along_with_a_movie() {
        let place = Place::new("songs");
        let c = Converter::new(tools());
        // The film's own sound is 440 Hz. Few samples, as in an old recording.
        let film = place.make("film.mp4", "-f lavfi -i color=red:s=320x240:r=30:d=10 -f lavfi -i sine=f=440:d=10:r=16000 -c:v libopenh264 -c:a aac");
        let mute = place.make("mute.mp4", "-f lavfi -i color=red:s=320x240:r=30:d=10 -c:v libopenh264");
        // 3000 Hz, and 2000 Hz only from second 4.
        let high = place.make("it's عال.mp3", "-f lavfi -i sine=f=3000:d=20 -f lavfi -i color=red:s=200x200:r=1:d=1 -map 0 -map 1 -c:v mjpeg -disposition:v attached_pic");
        let late = place.make("late.m4a", "-f lavfi -i anullsrc=r=44100:cl=mono:d=4 -f lavfi -i sine=f=2000:d=6 -filter_complex [0][1]concat=n=2:v=0:a=1 -c:a aac");
        let piece = |path: Option<&Path>, start: f64, end: f64| Piece { path: path.map(Into::into), part: Part { start, end }, ..Piece::default() };
        let song = |path: &Path, from: f64, to: f64, start: f64| Song { path: path.into(), from, to, start, volume: 1.0, fade_in: 0.0, fade_out: 0.0 };
        let near = |a: f64, b: f64| (a - b).abs() < 1.5;
        let (own, up) = (tone(&film, 1.0, 440), tone(&high, 1.0, 3000));
        // 10 seconds of film with 2 black ones in the middle.
        let pieces = [piece(Some(&film), 0.0, 5.0), piece(None, 0.0, 2.0), piece(Some(&film), 5.0, 8.0)];
        let silent = [piece(Some(&mute), 0.0, 5.0), piece(None, 0.0, 2.0), piece(Some(&mute), 5.0, 8.0)];
        // Both at once from 6 to 8. The second is half as loud and begins at second 4 of its file.
        let songs = [song(&high, 2.0, 8.0, 3.0), Song { volume: 0.5, ..song(&late, 6.0, 9.0, 4.0) }];
        let low = tone(&late, 5.0, 2000) - 6.0;
        for format in [Mp4, Webm, Mkv, Avi, Mp3, Wav, Flac, Opus] {
            for (pieces, heard) in [(&pieces, true), (&silent, false)] {
                let file = c.movie(pieces, &[], &songs, &ask(format), &place.out(), |_| {}).unwrap_or_else(|e| panic!("{format:?} {heard}: {}", e.error));
                let made = c.look(&file).unwrap();
                assert!((made.duration - 10.0).abs() < 0.2, "{format:?} lasts {}", made.duration);
                assert_eq!(made.streams.len(), if format.is_video() { 2 } else { 1 });
                assert!(made.sound().unwrap().sample_rate >= 44_100);
                for (at, hz, wanted) in [
                    (1.0, 440, heard.then_some(own)), (5.6, 440, None), (8.0, 440, heard.then_some(own)),
                    (1.0, 3000, None), (2.1, 3000, Some(up)), (7.1, 3000, Some(up)), (8.1, 3000, None),
                    (5.1, 2000, None), (6.1, 2000, Some(low)), (8.1, 2000, Some(low)), (9.1, 2000, None),
                ] {
                    let found = tone(&file, at, hz);
                    assert!(wanted.map_or(found < -45.0, |w| near(found, w)), "{format:?} {heard}, {hz} Hz at {at}: {found} instead of {wanted:?}");
                }
            }
        }
        // It gets loud in 4 seconds and quiet in 4, at the end of the movie and not of its file.
        let fading = [Song { fade_in: 4.0, fade_out: 4.0, ..song(&high, 0.0, 20.0, 0.0) }];
        let file = c.movie(&silent, &[], &fading, &ask(Mp4), &place.out(), |_| {}).unwrap();
        for (at, less) in [(0.6, 12.0), (1.6, 6.0), (4.6, 0.0), (7.6, 6.0), (8.6, 12.0)] {
            assert!((tone(&file, at, 3000) - up + less).abs() < 2.0, "at {at}: {} from {up}", tone(&file, at, 3000));
        }
        // Together with a small video that is heard too.
        let small = [Top { path: Some(late.clone()), png: vec![], from: 0.0, to: 3.0, left: 0.0, top: 0.0, width: 0.3, height: 0.3, start: Some(4.0), sound: true }];
        assert_eq!(c.movie(&pieces, &small, &songs, &ask(Mp4), &place.out(), |_| {}).unwrap_err().error, "This picture cannot be used.");
        let small = [Top { path: Some(film.clone()), start: Some(0.0), from: 5.0, to: 7.0, ..small[0].clone() }];
        let file = c.movie(&silent, &small, &songs, &ask(Mp4), &place.out(), |_| {}).unwrap();
        assert!(near(tone(&file, 5.6, 440), own) && near(tone(&file, 5.6, 3000), up) && tone(&file, 1.0, 440) < -45.0);
        // A GIF has no sound, but it can be made. What begins after the end is left out.
        assert_eq!(c.look(&c.movie(&pieces, &[], &songs, &ask(Gif), &place.out(), |_| {}).unwrap()).unwrap().streams.len(), 1);
        assert!(c.movie(&pieces, &[], &[song(&high, 30.0, 40.0, 0.0)], &ask(Mp4), &place.out(), |_| {}).is_ok());
        let error = |song| c.movie(&pieces, &[], &[song], &ask(Mp4), &place.out(), |_| {}).unwrap_err().error;
        assert_eq!(error(song(&mute, 0.0, 5.0, 0.0)), "The added file has no sound.");
        assert_eq!(error(song(&high, 5.0, 5.0, 0.0)), "These changes cannot be made to this file.");
    }

    #[test]
    fn merges_alike_files_as_they_are() {
        let place = Place::new("alike");
        let c = Converter::new(tools());
        let clip = |name: &str, colour: &str| place.make(name, &format!("-f lavfi -i color={colour}:s=640x360:r=30:d=2 -f lavfi -i sine=d=2 -c:v libopenh264 -b:v 1M -c:a aac"));
        let turn = |file: &Path| {
            let turned = file.with_extension("turned.mp4");
            assert!(ffmpeg().args(["-v", "error", "-y", "-display_rotation", "90", "-i"]).arg(file).args(["-c", "copy"]).arg(&turned).status().unwrap().success());
            turned
        };
        let (red, blue) = (clip("it's red.mp4", "red"), clip("أزرق.mp4", "blue"));
        let look = |f: &Path| c.look(f).unwrap();
        assert!(alike(&[look(&red), look(&blue)], &ask(Mp4)));
        assert!(!alike(&[look(&red), look(&blue)], &ask(Webm)));
        assert!(!alike(&[look(&red), look(&turn(&blue))], &ask(Mp4)));
        let small = c.convert(&blue, &Wanted { height: Some(240.0), ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        assert!(!alike(&[look(&red), look(&small)], &ask(Mp4)));

        // Called directly, so that a failure is not hidden by encoding instead.
        let files = [red.clone(), blue.clone(), red.clone()];
        let all: Vec<_> = files.iter().map(|f| look(f)).collect();
        let direct = place.0.join("direct.mp4");
        c.join_copies(&files, &all, &ask(Mp4), &direct, |_| {}).unwrap();
        for file in [direct, c.merge(&files, &ask(Mkv), &place.out(), |_| {}).unwrap()] {
            assert!((look(&file).duration - 6.0).abs() < 0.2);
            assert!(is(colour(&file, 1.0), RED) && is(colour(&file, 3.0), BLUE) && is(colour(&file, 5.0), RED), "{file:?}");
        }
        // Phone videos stay the right way up.
        let file = c.merge(&[turn(&red), turn(&blue)], &ask(Mp4), &place.out(), |_| {}).unwrap();
        assert_eq!(look(&file).video().unwrap().seen(), (360.0, 640.0));
    }

    /// The colours of the four corners: top left, top right, bottom left, bottom right.
    fn corners(file: &Path) -> String {
        ["crop=2:2:10:10", "crop=2:2:iw-12:10", "crop=2:2:10:ih-12", "crop=2:2:iw-12:ih-12"].iter().map(|crop| {
            let found = colour_at(file, 0.5, crop);
            [('r', RED), ('g', LIME), ('b', BLUE), ('w', [255, 255, 255])].iter().find(|(_, c)| is(found, *c)).map_or('?', |(name, _)| *name)
        }).collect()
    }

    #[test]
    fn fixes_the_picture() {
        let place = Place::new("fix");
        let c = Converter::new(tools());
        let boxes = "color=red:s=640x360:r=25:d=2,drawbox=320:0:320:180:lime:fill,drawbox=0:180:320:180:blue:fill,drawbox=320:180:320:180:white:fill";
        let film = place.make("film.mp4", &format!("-f lavfi -i {boxes} -f lavfi -i sine=d=2 -c:v libopenh264 -b:v 2M -c:a aac"));
        assert_eq!(corners(&film), "rgbw");
        let none = Fix::default();
        let crop = |x, y, w, h| Some(Crop { x, y, w, h });
        for (fix, wanted, size) in [
            (Fix { turns: 1, ..none }, "brwg", (360.0, 640.0)),
            (Fix { turns: 2, ..none }, "wbgr", (640.0, 360.0)),
            (Fix { turns: 3, ..none }, "gwrb", (360.0, 640.0)),
            (Fix { mirror: true, ..none }, "grwb", (640.0, 360.0)),
            (Fix { flip: true, ..none }, "bwrg", (640.0, 360.0)),
            // Turned first, then mirrored.
            (Fix { turns: 1, mirror: true, ..none }, "rbgw", (360.0, 640.0)),
            (Fix { crop: crop(0.5, 0.0, 0.5, 0.5), ..none }, "gggg", (320.0, 180.0)),
            // The crop is of the turned picture: its top half is blue and red.
            (Fix { turns: 1, crop: crop(0.0, 0.0, 1.0, 0.5), ..none }, "brbr", (360.0, 320.0)),
        ] {
            let file = c.edit(&film, fix, &ask(Mp4), &place.out(), |_| {}).unwrap_or_else(|e| panic!("{fix:?}: {}", e.error));
            let made = c.look(&file).unwrap();
            assert_eq!((corners(&file).as_str(), (made.streams[0].width, made.streams[0].height)), (wanted, size), "{fix:?}");
            assert!((made.duration - 2.0).abs() < 0.1 && made.streams.len() == 2);
        }
        // A phone video: what is seen is turned, not what is saved.
        let phone = place.0.join("phone.mp4");
        assert!(ffmpeg().args(["-v", "error", "-y", "-display_rotation", "-90", "-i"]).arg(&film).args(["-c", "copy"]).arg(&phone).status().unwrap().success());
        let seen = corners(&phone);
        assert_eq!(seen, "brwg");
        assert_eq!(c.details(&phone).unwrap().width, 360.0);
        let file = c.edit(&phone, Fix { turns: 3, ..none }, &ask(Webm), &place.out(), |_| {}).unwrap();
        assert_eq!(corners(&file), "rgbw");
        // A smaller picture as well, and a size limit.
        let file = c.edit(&film, Fix { turns: 1, ..none }, &Wanted { height: Some(180.0), fit: Some(0.1), ..ask(Mkv) }, &place.out(), |_| {}).unwrap();
        assert!(bytes(&file) < 100_000 && c.look(&file).unwrap().streams[0].width == 180.0);
        for bad in [Fix { crop: crop(0.6, 0.0, 0.6, 1.0), ..none }, Fix { speed: 0.0, ..none }, Fix { speed: f64::NAN, ..none }] {
            assert_eq!(c.edit(&film, bad, &ask(Mp4), &place.out(), |_| {}).unwrap_err().error, "These changes cannot be made to this file.");
        }
    }

    /// How loud one tone is, in decibels.
    fn tone(file: &Path, at: f64, hz: u32) -> f64 {
        let filter = format!("bandpass=f={hz}:width_type=h:w=60,bandpass=f={hz}:width_type=h:w=60,volumedetect");
        let out = ffmpeg().args(["-ss", &at.to_string(), "-t", "0.8", "-i"]).arg(file).args(["-map", "0:a:0", "-af", &filter, "-f", "null", "-"]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        text.split("mean_volume: ").nth(1).and_then(|t| t.split(' ').next()).and_then(|t| t.parse().ok()).unwrap_or(-91.0)
    }

    #[test]
    fn changes_the_sound() {
        let place = Place::new("mix");
        let c = Converter::new(tools());
        // The film's own sound is 440 Hz, the music 3000 Hz.
        let film = place.make("film.mp4", "-f lavfi -i color=red:s=320x240:r=30:d=8 -f lavfi -i sine=f=440:d=8 -c:v libopenh264 -c:a aac");
        let mute = place.make("mute.mp4", "-f lavfi -i color=red:s=320x240:r=30:d=8 -c:v libopenh264");
        let music = place.make("it's music.mp3", "-f lavfi -i sine=f=3000:d=3 -f lavfi -i color=red:s=200x200:r=1:d=1 -map 0 -map 1 -c:v mjpeg -disposition:v attached_pic");
        let song = place.make("song.mp3", "-f lavfi -i sine=f=440:d=8");
        let plain = Mix { keep: true, volume: 1.0, even: false, music: None };
        let with = |volume, repeat| Some(Music { file: music.clone(), volume, repeat });
        let save = |file: &Path, mix: &Mix, format| c.sound(file, mix, &ask(format), &place.out(), |_| {});
        let (own, other) = (tone(&film, 1.0, 440), tone(&music, 1.0, 3000));
        let near = |a: f64, b: f64| (a - b).abs() < 1.5;

        for format in [Mp4, Mkv, Webm, Mp3, M4a, Wav, Flac] {
            for (volume, change) in [(0.5, -6.0), (2.0, 6.0)] {
                let file = save(&film, &Mix { volume, ..plain.clone() }, format).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
                assert!(near(tone(&file, 4.0, 440), own + change), "{format:?} {volume}: {} from {own}", tone(&file, 4.0, 440));
                assert!((c.look(&file).unwrap().duration - 8.0).abs() < 0.2);
            }
            // Music along with the film, repeated, and not repeated.
            for repeat in [true, false] {
                let file = save(&film, &Mix { music: with(0.5, repeat), ..plain.clone() }, format).unwrap_or_else(|e| panic!("{format:?}: {}", e.error));
                let made = c.look(&file).unwrap();
                assert!((made.duration - 8.0).abs() < 0.2, "{format:?} lasts {}", made.duration);
                assert_eq!(made.streams.iter().filter(|s| s.kind == "audio").count(), 1);
                assert!(near(tone(&file, 1.0, 440), own) && near(tone(&file, 1.0, 3000), other - 6.0), "{format:?}");
                assert!(near(tone(&file, 6.5, 440), own) && (tone(&file, 6.5, 3000) > -50.0) == repeat, "{format:?} {repeat}: {}", tone(&file, 6.5, 3000));
            }
        }
        // Instead of the film's own sound, and for a film without any.
        for (source, keep) in [(&film, false), (&mute, true)] {
            for format in [Mp4, Webm] {
                let file = save(source, &Mix { keep, music: with(1.0, true), ..plain.clone() }, format).unwrap();
                assert!(tone(&file, 5.0, 440) < -50.0 && near(tone(&file, 5.0, 3000), other));
            }
        }
        // A sound file with music.
        let file = save(&song, &Mix { music: with(1.0, true), ..plain.clone() }, Mp3).unwrap();
        assert!(near(tone(&file, 5.0, 440), tone(&song, 5.0, 440)) && near(tone(&file, 5.0, 3000), other));

        // Without sound. The picture is copied, bit for bit.
        let silent = save(&film, &Mix { keep: false, ..plain.clone() }, Mp4).unwrap();
        assert_eq!(codecs(&c.look(&silent).unwrap()), ["h264"]);
        let louder = save(&film, &Mix { volume: 2.0, music: with(1.0, true), ..plain.clone() }, Mp4).unwrap();
        let picture = |f: &Path| ffmpeg().args(["-v", "error", "-i"]).arg(f).args("-map 0:v -c copy -f h264 -".split(' ')).output().unwrap().stdout;
        assert!(!picture(&film).is_empty() && picture(&film) == picture(&silent) && picture(&film) == picture(&louder));

        assert_eq!(save(&film, &Mix { keep: false, ..plain.clone() }, Mp3).unwrap_err().error, "No sound would be left. Choose a video format or add a sound.");
        let no_sound = Some(Music { file: mute.clone(), volume: 1.0, repeat: true });
        assert_eq!(save(&film, &Mix { music: no_sound, ..plain.clone() }, Mp4).unwrap_err().error, "The added file has no sound.");
    }

    const SRT: &str = "1\r\n00:00:01,000 --> 00:00:03,000\r\nمرحبا بالعالم\r\n\r\n2\r\n00:00:05,000 --> 00:00:07,000\r\n<i>كيف</i> الحال؟\r\nHello\r\n";
    const ASS: &str = "[Script Info]\nScriptType: v4.00+\nPlayResX: 320\nPlayResY: 240\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,30,&H0000FF00,&H0,&H0,&H0,0,0,0,0,100,100,0,0,1,1,0,2,10,10,10,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,مرحبا بالعالم\n";
    /// 1256 for the letters used in `SRT`.
    fn old_arabic(text: &str) -> Vec<u8> {
        let known = [('م', 0xe3), ('ر', 0xd1), ('ح', 0xcd), ('ب', 0xc8), ('ا', 0xc7), ('ل', 0xe1), ('ع', 0xda), ('ك', 0xdf), ('ي', 0xed), ('ف', 0xdd), ('؟', 0xbf)];
        text.chars().map(|c| known.iter().find(|(k, _)| *k == c).map_or(c as u8, |(_, b)| *b)).collect()
    }
    fn picture(f: &Path) -> Vec<u8> {
        ffmpeg().args(["-v", "error", "-i"]).arg(f).args("-map 0:v -c copy -f h264 -".split(' ')).output().unwrap().stdout
    }

    #[test]
    fn adds_and_saves_subtitles() {
        let place = Place::new("words");
        let c = Converter::new(tools());
        let film = place.make("film.mp4", "-f lavfi -i color=black:s=320x240:r=30:d=6 -f lavfi -i sine=d=6 -c:v libopenh264 -c:a aac");
        let put = |name: &str, bytes: &[u8]| { let f = place.0.join(name); fs::write(&f, bytes).unwrap(); Words { file: Some(f), track: None } };
        let wide: Vec<u8> = [0xff, 0xfe].into_iter().chain(SRT.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let all = [
            put("new.srt", SRT.as_bytes()), put("old.srt", &old_arabic(SRT)), put("wide.SRT", &wide),
            put("web.vtt", format!("WEBVTT\n\n{}", SRT.replace(',', ".").replace("\r", "")).as_bytes()), put("styled.ass", ASS.as_bytes()),
        ];
        let first = "مرحبا بالعالم";
        for words in &all {
            let name = words.file.as_ref().unwrap();
            let lines = c.lines(&film, words).unwrap_or_else(|e| panic!("{name:?}: {}", e.error));
            assert_eq!((lines[0].start, lines[0].end), (1.0, 3.0), "{name:?}");
            assert!(lines[0].text.contains(first), "{name:?}: {lines:?}");
            assert!(lines.len() == 1 || (lines[1].text.contains("الحال؟\nHello") && lines.len() == 2), "{name:?}: {lines:?}");
            for format in [Mp4, Mkv, Webm] {
                let file = c.subtitle(&film, words, Way::Add, &ask(format), &place.out(), |_| {}).unwrap_or_else(|e| panic!("{name:?} {format:?}: {}", e.error));
                let details = c.details(&file).unwrap();
                assert!((details.duration - 6.0).abs() < 1.1, "{name:?} {format:?} lasts {}", details.duration);
                assert_eq!(details.subtitles.len(), 1);
                let inside = Words { file: None, track: Some(details.subtitles[0].index) };
                assert!(c.lines(&file, &inside).unwrap()[0].text.contains(first), "{name:?} {format:?}");
                if format != Webm {
                    assert!(!picture(&film).is_empty() && picture(&film) == picture(&file), "{name:?} {format:?}");
                }
                // And out again.
                let saved = c.subtitle(&file, &inside, Way::Save, &ask(Mp3), &place.out(), |_| {}).unwrap();
                assert_eq!(saved.extension().unwrap(), if format == Mkv && lines.len() == 1 { "ass" } else { "srt" });
                assert!(saved.file_name().unwrap().to_string_lossy().starts_with("film edited"));
                assert!(fs::read_to_string(&saved).unwrap().contains(first));
            }
        }
        // Subtitles that were there stay, after the new ones.
        let one = c.subtitle(&film, &all[0], Way::Add, &ask(Mkv), &place.out(), |_| {}).unwrap();
        for format in [Mp4, Mkv, Webm] {
            let two = c.subtitle(&one, &all[4], Way::Add, &ask(format), &place.out(), |_| {}).unwrap();
            let tracks = c.details(&two).unwrap().subtitles;
            let count = |t: &Track| c.lines(&two, &Words { file: None, track: Some(t.index) }).unwrap().len();
            assert_eq!(tracks.iter().map(count).collect::<Vec<_>>(), [1, 2], "{format:?}");
        }

        let bad = "This is not a subtitle file, or it is damaged.";
        for words in [put("bad.srt", b"nothing here"), put("empty.ass", b""), put("a.txt", SRT.as_bytes())] {
            assert_eq!(c.lines(&film, &words).unwrap_err().error, bad);
            for way in [Way::Add, Way::Burn] {
                assert_eq!(c.subtitle(&film, &words, way, &ask(Mp4), &place.out(), |_| {}).unwrap_err().error, bad);
            }
        }
        assert_eq!(c.subtitle(&film, &all[0], Way::Add, &ask(Mp3), &place.out(), |_| {}).unwrap_err().error, "Choose a video format on the main screen first.");
        assert!(!fs::read_dir(place.out()).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().contains("unfinished")));
        assert_eq!(alphabet("Il était une fois, à côté".chars().map(|c| c as u8).collect::<Vec<_>>().as_slice()), Some("CP1252"));
    }

    #[test]
    fn draws_subtitles_into_the_picture() {
        let place = Place::new("burn");
        let c = Converter::new(tools());
        // Every sign that means something to ffmpeg.
        let odd = place.0.join("it's, [a]; b=c %d 100% #1");
        fs::create_dir_all(&odd).unwrap();
        let film = place.make("it's, [a]; b=c %d 100% #1/film.mkv", "-f lavfi -i color=black:s=320x240:r=30:d=6 -f lavfi -i sine=d=6 -c:v libopenh264 -c:a aac");
        let put = |name: &str, text: &str| { let f = odd.join(name); fs::write(&f, text).unwrap(); Words { file: Some(f), track: None } };
        let (srt, ass) = (put("a b.srt", SRT), put("a b.ass", ASS));
        // How many dots of the lower third are bright, of red and of green.
        let light = |f: &Path, at: f64| {
            let out = ffmpeg().args(["-v", "error", "-ss", &at.to_string(), "-i"]).arg(f)
                .args("-map 0:v:0 -frames:v 1 -vf crop=iw:ih/3:0:ih*2/3,format=rgb24 -f rawvideo -".split(' ')).output().unwrap().stdout;
            assert!(!out.is_empty());
            [0, 1].map(|n| out.chunks(3).filter(|dot| dot[n] > 150).count())
        };
        let check = |file: &Path, name: &str| {
            assert!(light(file, 2.0)[1] > 40 && light(file, 4.0) == [0, 0], "{name}: {:?} and {:?}", light(file, 2.0), light(file, 4.0));
            let made = c.look(file).unwrap();
            assert!(!made.streams.iter().any(|s| s.kind == "subtitle") && made.sound().is_some() && (made.duration - 6.0).abs() < 0.2, "{name}");
        };
        for format in [Mp4, Mkv, Webm] {
            check(&c.subtitle(&film, &srt, Way::Burn, &ask(format), &place.out(), |_| {}).unwrap(), "srt");
            let green = c.subtitle(&film, &ass, Way::Burn, &ask(format), &place.out(), |_| {}).unwrap();
            check(&green, "ass");
            assert_eq!(light(&green, 2.0)[0], 0, "the style was lost");
        }
        // Tracks inside the video, the second of them with a style.
        let with = c.subtitle(&film, &srt, Way::Add, &ask(Mkv), &odd, |_| {}).unwrap();
        let both = c.subtitle(&with, &ass, Way::Add, &ask(Mkv), &odd, |_| {}).unwrap();
        for t in c.details(&both).unwrap().subtitles {
            check(&c.subtitle(&both, &Words { file: None, track: Some(t.index) }, Way::Burn, &ask(Mp4), &place.out(), |_| {}).unwrap(), "inside");
        }
        // An invisible mark puts the full stop on the Arabic side. It must be there without, too.
        let shown = ["\u{200f}", ""].map(|mark| {
            let words = put("stop.srt", &format!("1\n00:00:01,000 --> 00:00:03,000\nمرحبا بالعالم.{mark}\n"));
            let file = c.subtitle(&film, &words, Way::Burn, &ask(Mp4), &place.out(), |_| {}).unwrap();
            ffmpeg().args(["-v", "error", "-ss", "2", "-i"]).arg(file).args("-map 0:v:0 -frames:v 1 -f rawvideo -".split(' ')).output().unwrap().stdout
        });
        assert!(!shown[0].is_empty() && shown[0] == shown[1]);
        // With a smaller picture and a size limit.
        let small = c.subtitle(&film, &srt, Way::Burn, &Wanted { height: Some(120.0), fit: Some(0.2), ..ask(Mp4) }, &place.out(), |_| {}).unwrap();
        assert!(light(&small, 2.0)[1] > 0 && light(&small, 4.0) == [0, 0]);
        assert!(bytes(&small) <= 200_000 && c.look(&small).unwrap().video().unwrap().height == 120.0);
    }

    #[test]
    fn makes_loudness_even() {
        let place = Place::new("even");
        let c = Converter::new(tools());
        // Ten quiet seconds, then ten loud ones.
        let film = place.make("film.mkv", "-f lavfi -i color=red:s=320x240:r=30:d=20 -f lavfi -i anoisesrc=d=20:c=pink:r=44100,volume=0.03+0.6*gte(t\\,10):eval=frame -c:v libopenh264 -c:a flac");
        let difference = |f: &Path| loudness(f, 17.0) - loudness(f, 7.0);
        assert!(difference(&film) > 20.0);
        for format in [Mp4, Webm, Mp3, Flac] {
            let file = c.sound(&film, &Mix { keep: true, volume: 1.0, even: true, music: None }, &ask(format), &place.out(), |_| {}).unwrap();
            println!("{format:?}: {:.1} before, {:.1} after", difference(&film), difference(&file));
            assert!(difference(&file) < 8.0, "{format:?}: {}", difference(&file));
            assert!(c.look(&file).unwrap().sound().unwrap().sample_rate <= 48_000);
        }
    }

    #[test]
    fn changes_the_speed() {
        let place = Place::new("speed");
        let c = Converter::new(tools());
        // Red, then blue from second 4. The sound stops there too.
        let film = place.make("film.mp4", "-f lavfi -i color=red:s=320x240:r=30:d=8,drawbox=0:0:320:240:blue:fill:enable=gte(t\\,4) -f lavfi -i sine=d=4,apad=whole_dur=8 -c:v libopenh264 -c:a aac");
        let song = place.make("song.mp3", "-f lavfi -i sine=d=4,apad=whole_dur=8");
        for speed in [0.25, 0.5, 0.75, 1.25, 1.5, 2.0, 4.0] {
            let fix = Fix { speed, ..Fix::default() };
            for (source, format) in [(&film, Mp4), (&film, Webm), (&film, Mp3), (&song, Mp3), (&song, Flac)] {
                let file = c.edit(source, fix, &ask(format), &place.out(), |_| {}).unwrap_or_else(|e| panic!("{speed} {format:?}: {}", e.error));
                let made = c.look(&file).unwrap();
                assert!((made.duration - 8.0 / speed).abs() < 0.25, "{speed} {format:?} lasts {}", made.duration);
                let [before, after] = [2.0, 6.0].map(|t| t / speed);
                assert!(loudness(&file, before) > -40.0 && loudness(&file, after) < -60.0, "{speed} {format:?}");
                if format.is_video() {
                    assert!(is(colour(&file, before), RED) && is(colour(&file, after), BLUE), "{speed} {format:?}");
                    assert!(made.streams[0].fps < 31.0, "{speed}: {}", made.streams[0].fps);
                }
            }
        }
    }
}
