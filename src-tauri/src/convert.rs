//! Everything that talks to FFmpeg.
use pmm_common::process::{Job, JobError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::Duration,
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
    Mkv,
    Webm,
    Mp3,
    M4a,
    Wav,
    Flac,
}
use Format::*;

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Mp4 => "mp4",
            Mkv => "mkv",
            Webm => "webm",
            Mp3 => "mp3",
            M4a => "m4a",
            Wav => "wav",
            Flac => "flac",
        }
    }
    fn is_video(self) -> bool {
        matches!(self, Mp4 | Mkv | Webm)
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

#[derive(Default)]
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
    cover: bool,
}

struct Media {
    duration: f64,
    /// Some files, such as TV recordings, do not start counting at 0.
    start: f64,
    bitrate: f64,
    streams: Vec<Stream>,
}

impl Media {
    fn has_video(&self) -> bool {
        self.streams.iter().any(|s| s.kind == "video" && !s.cover)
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
        Stream {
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
            cover: number(&s["disposition"]["attached_pic"]) == 1.0,
        }
    });
    Media { duration: number(&all["format"]["duration"]), start: number(&all["format"]["start_time"]), bitrate: number(&all["format"]["bit_rate"]), streams: streams.collect() }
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
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct Part {
    pub start: f64,
    pub end: f64,
}

/// What the page needs to know before cutting a file.
#[derive(Serialize, Debug)]
pub struct Details {
    duration: f64,
    video: bool,
}

/// A bitrate that looks good in H.264 for this many pixels.
fn good_bitrate(pixels: f64, fps: f64) -> f64 {
    5_000_000.0 * (pixels / 921_600.0).powf(0.75) * (fps.min(120.0) / 30.0).sqrt()
}

/// The H.264 encoder aims at a bitrate, so it is worked out from the picture size and what the original used.
fn video_bitrate(v: &Stream, shrink: f64, whole_file: f64, quality: Level) -> f64 {
    let original = if v.bitrate > 0.0 { v.bitrate } else { whole_file };
    // Newer codecs need less for the same picture.
    let room = if matches!(v.codec.as_str(), "hevc" | "av1" | "vp9") { 2.0 } else { 1.3 };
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

/// What a file with a size limit is aimed at.
#[derive(Clone, Copy)]
struct Budget {
    bytes: f64,
    /// Makes the picture smaller still, after a try that came out too large.
    shrink: f64,
}

/// The part of the command that says what goes into the new file. With `copy`, whatever the new
/// format can hold is copied as it is; without it, everything is encoded again. With `budget`,
/// the bitrates are chosen so that the file takes about that many bytes.
fn plan(media: &Media, wanted: &Wanted, copy: bool, budget: Option<Budget>) -> Result<Vec<String>, Failure> {
    let format = wanted.format;
    let of = |kind: &'static str| media.streams.iter().filter(move |s| s.kind == kind && !s.cover);
    let mut args: Vec<String> = vec![];
    let mut add = |text: &str| args.extend(text.split(' ').map(str::to_owned));
    let video = of("video").next();
    let audio: Vec<_> = of("audio").collect();
    let too_small = || Failure::new("This size is too small for this file. Choose a larger one.");
    // Bits per second for everything together, with a little kept for the file's own bookkeeping.
    let total = match budget {
        Some(_) if media.duration <= 0.0 => return Err(Failure::new("This file does not say how long it is, so its size cannot be chosen.")),
        Some(b) => Some(b.bytes * 8.0 * 0.97 / media.duration),
        None => None,
    };
    // Sound that is already small enough is not made worse by encoding it once more.
    let keep_sound = |a: &Stream| copy && (wanted.sound != Level::Small || (a.bitrate > 0.0 && a.bitrate <= sound_bitrate(a, wanted.sound) * 1.1));

    if !format.is_video() {
        let Some(a) = audio.first() else { return Err(Failure::new("This file has no sound.")) };
        add(&format!("-map 0:{}", a.index));
        let mut rate = sound_bitrate(a, wanted.sound);
        if format == Mp3 {
            rate = rate.min(320_000.0);
        }
        if let Some(total) = total.filter(|_| matches!(format, Mp3 | M4a)) {
            // MP3 only knows certain bitrates.
            let steps = [320.0, 256.0, 224.0, 192.0, 160.0, 128.0, 112.0, 96.0, 80.0, 64.0, 56.0, 48.0, 40.0, 32.0];
            rate = steps.into_iter().map(|k| k * 1000.0).find(|r| *r <= rate.min(total)).ok_or_else(too_small)?;
        }
        let stereo = if a.channels > 2 { " -ac 2" } else { "" };
        match (format, a.codec.as_str()) {
            (Mp3, "mp3") | (M4a, "aac") if keep_sound(a) => add("-c:a copy"),
            (M4a, "alac") if copy && wanted.sound == Level::High => add("-c:a copy"),
            (Flac, "flac") if copy => add("-c:a copy"),
            (Mp3, _) => add(&format!("-c:a libmp3lame -b:a {rate:.0}{stereo}")),
            (M4a, _) => add(&format!("-c:a aac -b:a {rate:.0}")),
            (Flac, _) => add("-c:a flac"),
            _ => add(if a.bits > 16 { "-c:a pcm_s24le" } else { "-c:a pcm_s16le" }),
        }
        let cover = media.streams.iter().find(|s| s.cover && matches!(s.codec.as_str(), "mjpeg" | "png"));
        if let (Some(c), true, true) = (cover, copy || budget.is_some(), format != Wav) {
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
    let plain = matches!(v.pixels.as_str(), "yuv420p" | "yuvj420p");
    let keep = copy
        && shrink == 1.0
        && (wanted.quality != Level::Small || budget.is_some())
        && match format {
            Mp4 => v.codec == "h264" && plain,
            Webm => matches!(v.codec.as_str(), "vp8" | "vp9" | "av1"),
            _ => true,
        };
    if keep {
        add("-c:v copy");
    } else {
        let mut left = None;
        if let Some(total) = total {
            let bits = total - audio.iter().map(|a| rate_of(a)).sum::<f64>();
            if bits < 60_000.0 {
                return Err(too_small());
            }
            // A smaller sharp picture is better than a large one full of blocks.
            for h in [1080.0, 720.0, 480.0, 360.0, 240.0] {
                if bits < 0.2 * good_bitrate(v.width * v.height * shrink * shrink, v.fps) {
                    shrink = shrink.min(h / side);
                }
            }
            shrink *= budget.map_or(1.0, |b| b.shrink);
            left = Some(bits);
        }
        let hdr = matches!(v.transfer.as_str(), "smpte2084" | "arib-std-b67");
        // Without this, HDR video from phones comes out grey.
        let colours = if hdr { "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv," } else { "" };
        let scale = if shrink < 1.0 { format!("round(iw*{shrink}/2)*2:round(ih*{shrink}/2)*2") } else { "trunc(iw/2)*2:trunc(ih/2)*2".into() };
        add(&format!("-vf {colours}scale={scale},format=yuv420p"));
        let quality = if left.is_some() { Level::High } else { wanted.quality };
        let rate = video_bitrate(v, shrink, media.bitrate, quality).min(left.unwrap_or(f64::MAX));
        if format == Webm {
            add("-c:v libvpx-vp9 -deadline good -cpu-used 4 -row-mt 1");
            match quality {
                _ if left.is_some() => add(&format!("-b:v {rate:.0}")),
                Level::High => add("-crf 24 -b:v 0"),
                Level::Normal => add("-crf 32 -b:v 0"),
                Level::Small => add("-crf 40 -b:v 0"),
            }
        } else {
            add(&format!("-c:v libopenh264 -profile:v high -b:v {rate:.0}"));
        }
    }

    for (i, a) in audio.iter().enumerate() {
        add(&format!("-map 0:{}", a.index));
        let fits = match format {
            Mp4 => matches!(a.codec.as_str(), "aac" | "mp3"),
            Webm => matches!(a.codec.as_str(), "opus" | "vorbis"),
            _ => true,
        };
        let rate = rate_of(a);
        if fits && keep_sound(a) {
            add(&format!("-c:a:{i} copy"));
        } else if format == Webm {
            add(&format!("-c:a:{i} libopus -b:a:{i} {rate:.0} -filter:a:{i} aformat=channel_layouts=7.1|5.1|stereo|mono"));
        } else {
            add(&format!("-c:a:{i} aac -b:a:{i} {rate:.0}"));
        }
    }

    // Subtitles made of pictures only fit in MKV.
    let mut count = 0;
    for s in of("subtitle") {
        let text = matches!(s.codec.as_str(), "subrip" | "ass" | "ssa" | "webvtt" | "mov_text" | "text");
        let codec = match format {
            Mkv if s.codec == "mov_text" => "srt",
            Mkv if copy => "copy",
            Mkv if text => "srt",
            Mp4 if text => "mov_text",
            Webm if text => "webvtt",
            _ => continue,
        };
        add(&format!("-map 0:{} -c:s:{count} {codec}", s.index));
        count += 1;
    }
    if format == Mp4 {
        add("-movflags +faststart");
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
        args.extend(["-c:a", "flac"].map(Into::into));
    }
    if matches!(extension, "mp4" | "m4v" | "mov" | "m4a" | "m4b") {
        args.extend(["-movflags", "+faststart"].map(Into::into));
    }
    args
}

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
fn free_name(folder: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut file = folder.join(format!("{stem}.{extension}"));
    let mut n = 2;
    while file.exists() {
        file = folder.join(format!("{stem} ({n}).{extension}"));
        n += 1;
    }
    file
}

pub struct Converter {
    tools: PathBuf,
    job: Job,
    /// For the cut screen, which can be used while something is being converted.
    preview: Mutex<Job>,
    /// The unfinished file, while there is one.
    part: Mutex<Option<PathBuf>>,
}

impl Converter {
    pub fn new(tools: PathBuf) -> Self {
        Self { tools, job: Job::default(), preview: Mutex::default(), part: Mutex::default() }
    }

    fn look(&self, file: &Path) -> Result<Media, Failure> {
        self.look_with(&self.job, file)
    }

    fn look_with(&self, job: &Job, file: &Path) -> Result<Media, Failure> {
        if !file.is_file() {
            return Err(Failure::new("The file was deleted or moved."));
        }
        let mut args: Vec<OsString> = ["-v", "error", "-show_streams", "-show_format", "-of", "json"].map(Into::into).into();
        args.push(file.into());
        let mut json = String::new();
        job.run(&self.tools.join("ffprobe.exe"), &args, |line| json.push_str(line)).map_err(|e| match e {
            JobError::Failed(_) => Failure::new("This is not a video or audio file, or it is damaged."),
            e => e.into(),
        })?;
        Ok(parse(&json))
    }

    pub fn convert(&self, file: &Path, wanted: &Wanted, folder: &Path, on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        let media = self.look(file)?;
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        self.save(folder, &stem, wanted.format.extension(), |part| self.make(file, &media, wanted, None, part, on_progress))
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
            return Err(Failure::new("This file does not say how long it is, so it cannot be cut."));
        }
        if !media.streams.iter().any(|s| s.kind == "audio" || (s.kind == "video" && !s.cover)) {
            return Err(Failure::new("This is not a video or audio file, or it is damaged."));
        }
        Ok(Details { duration: media.duration, video: media.has_video() })
    }

    /// One picture of the video as a JPEG, for videos that the page cannot play.
    pub fn still(&self, file: &Path, at: f64) -> Result<Vec<u8>, Failure> {
        let job = self.preview.lock().unwrap();
        let picture = std::env::temp_dir().join(format!("MMBasicStudio picture {}.jpg", std::process::id()));
        let mut args: Vec<OsString> = ["-v", "error", "-nostdin", "-y", "-ss"].map(Into::into).into();
        args.extend([format!("{at:.3}").into(), "-i".into(), file.into()]);
        args.extend("-map 0:V:0 -frames:v 1 -vf scale=iw*sar:ih,scale=-2:min(480\\,ih) -q:v 4 -f image2 -update 1".split(' ').map(Into::into));
        args.push(picture.clone().into());
        let run = job.run(&self.tools.join("ffmpeg.exe"), &args, |_| {});
        let bytes = fs::read(&picture);
        let _ = fs::remove_file(&picture);
        run?;
        bytes.map_err(|_| Failure::new("There is no picture here."))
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
    pub fn cut(&self, file: &Path, part: &Part, folder: &Path, mut on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        let media = self.look(file)?;
        let end = if media.duration > 0.0 { part.end.min(media.duration) } else { part.end };
        let start = part.start.max(0.0);
        // Written this way round so that NaN is refused too.
        if !(end - start > 0.0) {
            return Err(Failure::new("The end must be after the start."));
        }
        let extension = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let stem = format!("{} cut", file.file_stem().unwrap_or_default().to_string_lossy());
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
            return self.save(folder, &stem, format.extension(), |to| self.make(file, &media, &wanted, Some((enter, start - enter)), to, on_progress));
        }

        // Matroska holds nearly everything, for kinds of files that cannot be written.
        let fallback = if video { "mkv" } else { "mka" };
        let mut copy = |extension: &str| {
            self.save(folder, &stem, extension, |to| {
                // A hair earlier, so that rounding does not leave out the full picture itself.
                let from = (start - 0.002).max(0.0);
                self.run(file, Some((from, Some(end - from))), &copy_plan(&media, extension), to, end - start, &mut on_progress)
            })
        };
        match copy(&extension) {
            Err(e) if extension != fallback && !e.cancelled && e.error != "The disk is full." => copy(fallback),
            result => result,
        }
    }

    /// Runs ffmpeg once. `cut` is where to enter the file and how much to read.
    fn run(&self, file: &Path, cut: Option<(f64, Option<f64>)>, args: &[String], to: &Path, duration: f64, mut on_progress: impl FnMut(Progress)) -> Result<(), Failure> {
        let mut all: Vec<OsString> = ["-v", "error", "-nostdin", "-y", "-progress", "pipe:1"].map(Into::into).into();
        if let Some((start, length)) = cut {
            all.extend(["-fflags".into(), "+genpts".into(), "-ss".into(), format!("{start:.3}").into()]);
            if let Some(length) = length {
                all.extend(["-t".into(), format!("{length:.3}").into()]);
            }
        }
        all.extend(["-i".into(), file.into()]);
        all.extend(args.iter().map(Into::into));
        all.push(to.into());
        let mut meter = Meter::default();
        self.job.run(&self.tools.join("ffmpeg.exe"), &all, |line| {
            if let Some(p) = meter.read(line, duration) {
                on_progress(p);
            }
        })?;
        Ok(())
    }

    /// `from` is where to enter the file and how much to leave out after that. What follows is as long as `media` says.
    fn make(&self, file: &Path, media: &Media, wanted: &Wanted, from: Option<(f64, f64)>, part: &Path, mut on_progress: impl FnMut(Progress)) -> Result<(), Failure> {
        let size = |f: &Path| f.metadata().map_or(0.0, |m| m.len() as f64);
        let limit = wanted.fit.filter(|_| !matches!(wanted.format, Wav | Flac)).map(|mb| mb * 1e6);
        let mut budget = limit.map(|bytes| Budget { bytes, shrink: 1.0 });
        // Copying keeps the size, so with a limit it only helps when the file is small enough already.
        let mut copy = from.is_none() && limit.is_none_or(|l| size(file) <= l);
        let mut tries = 0;
        loop {
            let mut args = plan(media, wanted, copy, budget)?;
            if let Some((_, skip)) = from {
                args.extend(["-ss".into(), format!("{skip:.3}"), "-t".into(), format!("{:.3}", media.duration)]);
            }
            let cut = from.map(|(enter, _)| (enter, None));
            match self.run(file, cut, &args, part, media.duration, |p| on_progress(Progress { again: tries > 0, ..p })) {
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
                    if wanted.format.is_video() && made > limit * 1.1 {
                        now.shrink *= 2.0 / 3.0;
                    } else {
                        now.bytes *= limit / made * 0.97;
                    }
                }
                // Some files have parts that cannot be copied into another format. Encoding them again works.
                Err(e) if copy && !e.cancelled && e.error != "The disk is full." && plan(media, wanted, false, budget)? != args => copy = false,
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
        self.job.cancel()
    }

    pub fn close(&self) {
        self.job.cancel();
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
            for (format, wanted) in [(Mp4, "h264 aac"), (Mkv, ""), (Webm, "vp9 opus"), (Mp3, "mp3"), (M4a, "aac"), (Wav, "pcm"), (Flac, "flac")] {
                let mut last = None;
                let file = c.convert(source, &ask(format), &place.out(), |p| last = p.percent).unwrap_or_else(|e| panic!("{source:?} {format:?}: {}", e.error));
                let made = c.look(&file).unwrap();
                assert!((made.duration - 3.0).abs() < 0.3, "{file:?} lasts {}", made.duration);
                assert!(last.unwrap() > 90.0);
                let found = codecs(&made).join(" ");
                let ok = match format {
                    Mp4 => found == "h264 aac" || found == "h264 mp3",
                    Mkv => made.streams.len() == 2,
                    _ => found.starts_with(wanted),
                };
                assert!(ok, "{file:?} has {found}");
            }
            assert!(source.exists());
        }
        // Four sources, seven formats, and no unfinished files.
        assert_eq!(fs::read_dir(place.out()).unwrap().count(), 28);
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
        let args = plan(&media, &ask(Mp4), true, None).unwrap().join(" ");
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
        for (format, mb) in [(Mp4, 3.0), (Mp4, 0.6), (Mkv, 1.5), (Webm, 1.0), (Mp3, 0.1), (M4a, 0.1)] {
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
                let file = c.cut(source, &Part { start, end: 8.0 }, &place.out(), |p| last = p.percent).unwrap_or_else(|e| panic!("{source:?}: {}", e.error));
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
        assert_eq!(c.cut(&odd, &Part { start: 0.0, end: 2.0 }, &place.out(), |_| {}).unwrap().file_name().unwrap(), "odd cut.mkv");
        assert_eq!(c.cut(&odd, &Part { start: 3.0, end: 3.0 }, &place.out(), |_| {}).unwrap_err().error, "The end must be after the start.");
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
            let file = c.cut(&source, &Part { start: 2.5, end: 6.0 }, &place.out(), |_| {}).unwrap_or_else(|e| panic!("{name}: {}", e.error));
            let made = c.look(&file).unwrap();
            println!("{:?}: {:.2} s, {:?}", file.file_name().unwrap(), made.duration, codecs(&made));
            assert!((made.duration - 3.5).abs() < 0.15, "{file:?} lasts {}", made.duration);
            assert_eq!(codecs(&made), codecs(&c.look(&source).unwrap()));
            assert_eq!(file.extension(), source.extension());
        }
    }
}
