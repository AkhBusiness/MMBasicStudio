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
    bitrate: f64,
    streams: Vec<Stream>,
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
    Media { duration: number(&all["format"]["duration"]), bitrate: number(&all["format"]["bit_rate"]), streams: streams.collect() }
}

/// The H.264 encoder aims at a bitrate, so it is worked out from the picture size and what the original used.
fn h264_bitrate(v: &Stream, whole_file: f64) -> u64 {
    let good = 5_000_000.0 * (v.width * v.height / 921_600.0).powf(0.75) * (v.fps.min(120.0) / 30.0).sqrt();
    let original = if v.bitrate > 0.0 { v.bitrate } else { whole_file };
    // Newer codecs need less for the same picture.
    let room = if matches!(v.codec.as_str(), "hevc" | "av1" | "vp9") { 2.0 } else { 1.3 };
    let wanted = if original > 0.0 { good.min(original * room) } else { good };
    wanted.max(500_000.0) as u64
}

/// The part of the command that says what goes into the new file. With `copy`, whatever the new
/// format can hold is copied as it is; without it, everything is encoded again.
fn plan(media: &Media, format: Format, copy: bool) -> Result<Vec<String>, Failure> {
    let of = |kind: &'static str| media.streams.iter().filter(move |s| s.kind == kind && !s.cover);
    let mut args: Vec<String> = vec![];
    let mut add = |text: &str| args.extend(text.split(' ').map(str::to_owned));
    let video = of("video").next();
    let audio: Vec<_> = of("audio").collect();

    if !format.is_video() {
        let Some(a) = audio.first() else { return Err(Failure::new("This file has no sound.")) };
        add(&format!("-map 0:{}", a.index));
        let stereo = if a.channels > 2 { " -ac 2" } else { "" };
        match (format, a.codec.as_str()) {
            (Mp3, "mp3") | (M4a, "aac" | "alac") | (Flac, "flac") if copy => add("-c:a copy"),
            (Mp3, _) => add(&format!("-c:a libmp3lame -q:a 2{stereo}")),
            (M4a, _) => add(&format!("-c:a aac -b:a {}", aac_bitrate(a))),
            (Flac, _) => add("-c:a flac"),
            _ => add(if a.bits > 16 { "-c:a pcm_s24le" } else { "-c:a pcm_s16le" }),
        }
        let cover = media.streams.iter().find(|s| s.cover && matches!(s.codec.as_str(), "mjpeg" | "png"));
        if let (Some(c), true, true) = (cover, copy, format != Wav) {
            add(&format!("-map 0:{} -c:v copy -disposition:v:0 attached_pic", c.index));
        }
        return Ok(args);
    }

    let Some(v) = video else { return Err(Failure::new("This file has no video. Choose an audio format.")) };
    add(&format!("-map 0:{}", v.index));
    let plain = matches!(v.pixels.as_str(), "yuv420p" | "yuvj420p");
    let keep = copy
        && match format {
            Mp4 => v.codec == "h264" && plain,
            Webm => matches!(v.codec.as_str(), "vp8" | "vp9" | "av1"),
            _ => true,
        };
    if keep {
        add("-c:v copy");
    } else {
        let hdr = matches!(v.transfer.as_str(), "smpte2084" | "arib-std-b67");
        // Without this, HDR video from phones comes out grey.
        let colours = if hdr { "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv," } else { "" };
        add(&format!("-vf {colours}scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p"));
        if format == Webm {
            add("-c:v libvpx-vp9 -crf 32 -b:v 0 -deadline good -cpu-used 4 -row-mt 1");
        } else {
            add(&format!("-c:v libopenh264 -profile:v high -b:v {}", h264_bitrate(v, media.bitrate)));
        }
    }

    for (i, a) in audio.iter().enumerate() {
        add(&format!("-map 0:{}", a.index));
        let keep = copy
            && match format {
                Mp4 => matches!(a.codec.as_str(), "aac" | "mp3"),
                Webm => matches!(a.codec.as_str(), "opus" | "vorbis"),
                _ => true,
            };
        if keep {
            add(&format!("-c:a:{i} copy"));
        } else if format == Webm {
            add(&format!("-c:a:{i} libopus -b:a:{i} {} -filter:a:{i} aformat=channel_layouts=7.1|5.1|stereo|mono", if a.channels > 2 { "320k" } else { "160k" }));
        } else {
            add(&format!("-c:a:{i} aac -b:a:{i} {}", aac_bitrate(a)));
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

fn aac_bitrate(a: &Stream) -> &'static str {
    if a.channels > 2 { "384k" } else { "192k" }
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
    /// The unfinished file, while there is one.
    part: Mutex<Option<PathBuf>>,
}

impl Converter {
    pub fn new(tools: PathBuf) -> Self {
        Self { tools, job: Job::default(), part: Mutex::default() }
    }

    fn look(&self, file: &Path) -> Result<Media, Failure> {
        let mut args: Vec<OsString> = ["-v", "error", "-show_streams", "-show_format", "-of", "json"].map(Into::into).into();
        args.push(file.into());
        let mut json = String::new();
        self.job.run(&self.tools.join("ffprobe.exe"), &args, |line| json.push_str(line)).map_err(|e| match e {
            JobError::Failed(_) => Failure::new("This is not a video or audio file, or it is damaged."),
            e => e.into(),
        })?;
        Ok(parse(&json))
    }

    pub fn convert(&self, file: &Path, format: Format, folder: &Path, mut on_progress: impl FnMut(Progress)) -> Result<PathBuf, Failure> {
        if !file.is_file() {
            return Err(Failure::new("The file was deleted or moved."));
        }
        let media = self.look(file)?;
        let part = folder.join(format!("MMBasicStudio unfinished {}.{}", std::process::id(), format.extension()));
        *self.part.lock().unwrap() = Some(part.clone());

        let mut run = |copy: bool| -> Result<(), Failure> {
            let mut args: Vec<OsString> = ["-v", "error", "-nostdin", "-y", "-progress", "pipe:1", "-i"].map(Into::into).into();
            args.push(file.into());
            args.extend(plan(&media, format, copy)?.into_iter().map(Into::into));
            args.push(part.clone().into());
            let mut meter = Meter::default();
            Ok(self.job.run(&self.tools.join("ffmpeg.exe"), &args, |line| {
                if let Some(p) = meter.read(line, media.duration) {
                    on_progress(p);
                }
            })?)
        };
        // Some files have parts that cannot be copied into another format. Encoding them again works.
        let again = plan(&media, format, true)? != plan(&media, format, false)?;
        let done = run(true).or_else(|e| if e.cancelled || !again || e.error == "The disk is full." { Err(e) } else { run(false) });

        let result = done.and_then(|()| {
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            let finished = free_name(folder, &stem, format.extension());
            fs::rename(&part, &finished).map_err(|_| Failure::new("MMBasicStudio may not read this file or save in this folder."))?;
            Ok(finished)
        });
        self.clean();
        result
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
            let ok = Command::new(tools().join("ffmpeg.exe")).args(["-v", "error", "-y"]).args(args.split(' ')).arg(&file).status().unwrap();
            assert!(ok.success(), "could not make {name}");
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
                let file = c.convert(source, format, &place.out(), |p| last = p.percent).unwrap_or_else(|e| panic!("{source:?} {format:?}: {}", e.error));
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
        let ok = Command::new(tools().join("ffmpeg.exe"))
            .args(["-v", "error"]).args(PICTURE.split(' ')).args(SOUND.split(' '))
            .arg("-i").arg(place.0.join("s.srt"))
            .args("-map 0 -map 1 -map 2 -vf scale=640:360,format=yuv420p -c:v libopenh264 -c:a aac -c:s srt".split(' '))
            .arg(&film).status().unwrap();
        assert!(ok.success());
        let media = c.look(&film).unwrap();
        let args = plan(&media, Mp4, true).unwrap().join(" ");
        assert!(args.contains("-c:v copy") && args.contains("-c:a:0 copy"), "{args}");
        let one = c.convert(&film, Mp4, &place.out(), |_| {}).unwrap();
        let two = c.convert(&film, Mp4, &place.out(), |_| {}).unwrap();
        assert_eq!(one.file_name().unwrap(), "film.mp4");
        assert_eq!(two.file_name().unwrap(), "film (2).mp4");
        assert_eq!(codecs(&c.look(&one).unwrap()), ["h264", "aac", "mov_text"]);
        let back = c.convert(&one, Mkv, &place.out(), |_| {}).unwrap();
        assert_eq!(codecs(&c.look(&back).unwrap()), ["h264", "aac", "subrip"]);
    }

    #[test]
    fn keeps_the_cover_and_handles_hdr() {
        let place = Place::new("cover");
        let c = Converter::new(tools());
        let song = place.make("song.mp3", &format!("{SOUND} -f lavfi -i color=red:s=200x200 -map 0 -map 1 -frames:v 1 -c:v mjpeg -disposition:v attached_pic"));
        for format in [M4a, Flac, Mp3] {
            let file = c.convert(&song, format, &place.out(), |_| {}).unwrap();
            assert!(c.look(&file).unwrap().streams.iter().any(|s| s.cover), "{file:?}");
        }
        assert_eq!(c.convert(&song, Mp4, &place.out(), |_| {}).unwrap_err().error, "This file has no video. Choose an audio format.");
        let hdr = place.make("hdr.mkv", &format!("{PICTURE} -vf scale=640:360,format=yuv420p10le,setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc:range=tv -c:v libsvtav1 -preset 10"));
        assert_eq!(c.look(&hdr).unwrap().streams[0].transfer, "smpte2084");
        let file = c.convert(&hdr, Mp4, &place.out(), |_| {}).unwrap();
        let made = c.look(&file).unwrap();
        assert_eq!((made.streams[0].codec.as_str(), made.streams[0].transfer.as_str()), ("h264", "bt709"));
        assert_eq!(c.convert(&hdr, Mp3, &place.out(), |_| {}).unwrap_err().error, "This file has no sound.");
    }

    #[test]
    fn bad_files_and_cancelling_leave_nothing() {
        let place = Place::new("stop");
        let c = Arc::new(Converter::new(tools()));
        let bad = place.0.join("bad.mp4");
        fs::write(&bad, "not a video").unwrap();
        assert_eq!(c.convert(&bad, Mp4, &place.out(), |_| {}).unwrap_err().error, "This is not a video or audio file, or it is damaged.");
        let long = place.make("long.avi", "-f lavfi -i testsrc2=s=1280x720:r=30:d=60 -c:v mpeg4");
        let (other, out) = (c.clone(), place.out());
        let run = thread::spawn(move || other.convert(&long, Webm, &out, |_| {}));
        let start = Instant::now();
        while fs::read_dir(place.out()).unwrap().count() == 0 && start.elapsed().as_secs() < 20 {
            thread::sleep(Duration::from_millis(50));
        }
        c.cancel();
        assert!(run.join().unwrap().unwrap_err().cancelled);
        assert_eq!(fs::read_dir(place.out()).unwrap().count(), 0);
    }
}
