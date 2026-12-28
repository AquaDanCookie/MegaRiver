//! Resolution, HDR and technical details of local videos through ffprobe, and preview
//! images through ffmpeg. Without those programs uploads simply have no badges.

use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Duration;

const MAX_REPORT: usize = 512 * 1024;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoInfo {
    pub labels: Vec<String>,
    pub summary: String,
    pub report: String,
    pub seconds: f64,
}

/// Results by path. `None` means the file was checked and is not a readable video.
pub type VideoCache = RwLock<HashMap<PathBuf, Option<Arc<VideoInfo>>>>;

const VIDEO: &str = " 3g2 3gp amv asf avi divx f4v flv m2t m2ts m4v mkv mov mp4 mpe mpeg mpg mts mxf nsv ogm ogv qt rm rmvb ts vob webm wmv y4m ";
const PHOTO: &str = " jpg jpeg png webp bmp gif tif tiff heic avif ";

fn has_extension(name: &str, list: &str) -> bool {
    let name = crate::tools::strip_part_suffix(name);
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| list.contains(&format!(" {} ", ext.to_ascii_lowercase())))
}

pub fn is_video(name: &str) -> bool {
    has_extension(name, VIDEO)
}

pub fn is_photo(name: &str) -> bool {
    has_extension(name, PHOTO)
}

/// The nearest standard name for a frame size. Cropped cinema frames and portrait
/// recordings map to the format they came from.
fn resolution(width: i64, height: i64) -> Option<String> {
    const H: [i64; 9] = [144, 240, 360, 480, 576, 720, 1080, 1440, 2160];
    const W: [i64; 9] = [256, 426, 640, 854, 1024, 1280, 1920, 2560, 3840];
    if width <= 0 || height <= 0 {
        return None;
    }
    let nearest = |size: i64, standard: &[i64; 9]| -> i64 {
        if size > 4096 || (size > 2160 && standard == &H) {
            return 2161;
        }
        let best = (0..9).rev().min_by_key(|&i| (size - standard[i]).abs());
        H[best.unwrap()]
    };
    let (low, high) = (width.min(height), width.max(height));
    let mut tier = nearest(low, &H);
    if high <= 3 * low {
        tier = tier.max(nearest(high, &W));
    }
    Some(if tier > 2160 {
        "2160p+".into()
    } else {
        format!("{tier}p")
    })
}

fn hdr(stream: &Value) -> Option<&'static str> {
    let side: String = stream["side_data_list"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["side_data_type"].as_str())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let transfer = stream["color_transfer"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    if side.contains("dovi") || side.contains("dolby vision") {
        Some("Dolby Vision")
    } else if transfer.contains("arib-std-b67") || transfer.contains("hlg") {
        Some("HLG")
    } else if transfer.contains("smpte2084")
        || ["mastering display", "content light", "dynamic hdr"]
            .iter()
            .any(|s| side.contains(s))
    {
        Some("HDR10")
    } else {
        None
    }
}

fn append_section(report: &mut String, title: &str, section: &Value) {
    report.push_str(&format!("\n[{title}]\n"));
    let clean = |s: &str| s.replace(char::is_control, " ").trim().to_string();
    for (key, value) in section.as_object().into_iter().flatten() {
        let text = match value {
            Value::Null => continue,
            // The local path is private, and the name is already in the header.
            _ if key == "filename" || key == "tags" => continue,
            Value::Object(flags) if key == "disposition" => flags
                .iter()
                .filter(|(_, v)| v.as_i64() == Some(1))
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            Value::String(s) => clean(s),
            other => other.to_string(),
        };
        if !text.is_empty() {
            report.push_str(&format!("{key} = {text}\n"));
        }
    }
    for (key, value) in section["tags"].as_object().into_iter().flatten() {
        if let Some(text) = value.as_str() {
            report.push_str(&format!("TAG:{} = {}\n", clean(key), clean(text)));
        }
    }
}

fn parse(name: &str, data: &Value) -> Option<VideoInfo> {
    let mut info = VideoInfo::default();
    info.report = format!("[General]\nfilename = {name}\n");
    append_section(&mut info.report, "Container", &data["format"]);
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut summary = Vec::new();
    let mut found = false;
    for stream in data["streams"].as_array()? {
        let kind = stream["codec_type"].as_str().unwrap_or("stream");
        let flag = |f: &str| stream["disposition"][f].as_i64() == Some(1);
        if kind == "video" && !flag("attached_pic") && !flag("still_image") {
            let (w, h) = (
                stream["width"].as_i64().unwrap_or(0),
                stream["height"].as_i64().unwrap_or(0),
            );
            let (tier, dynamic) = (resolution(w, h), hdr(stream));
            if !found {
                info.labels.extend(tier);
                info.labels.extend(dynamic.map(str::to_string));
                summary.push(stream["codec_name"].as_str().unwrap_or("").to_uppercase());
                summary.push(format!("{w} x {h}"));
                let rate = stream["avg_frame_rate"]
                    .as_str()
                    .and_then(|r| r.split_once('/'))
                    .and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?))
                    .filter(|r| r.is_finite() && *r > 0.0);
                if let Some(rate) = rate {
                    let text = format!("{rate:.3}");
                    let text = text.trim_end_matches('0').trim_end_matches('.');
                    summary.push(format!("{text} fps"));
                }
                summary.extend(dynamic.map(str::to_string));
            }
            found = true;
        }
        let n = counts.entry(kind.to_string()).or_default();
        *n += 1;
        let mut title = kind.to_string();
        title[..1].make_ascii_uppercase();
        append_section(&mut info.report, &format!("{title} #{n}"), stream);
    }
    if !found {
        return None;
    }
    for (i, chapter) in data["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        append_section(&mut info.report, &format!("Chapter #{}", i + 1), chapter);
    }
    info.seconds = data["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse().ok())
        .unwrap_or(0.0);
    if info.seconds >= 1.0 {
        let s = info.seconds as u64;
        summary.push(format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60));
    }
    summary.retain(|s| !s.is_empty());
    info.summary = summary.join(", ");
    if info.report.len() > MAX_REPORT {
        info.report.clear();
    }
    Some(info)
}

/// Local media containers only: no network protocols, playlists or concat scripts.
const INPUT_LIMITS: [&str; 8] = [
    "-v",
    "error",
    "-protocol_whitelist",
    "file",
    "-analyzeduration",
    "5000000",
    "-probesize",
    "8388608",
];
const VIDEO_FORMATS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,asf,avi,flv,live_flv,mpegts,mpegvideo,mpeg,m4v,mxf,nsv,ogg,rm,yuv4mpegpipe,amv,hevc,h264";

async fn run_tool(program: &str, args: Vec<std::ffi::OsString>) -> Option<Vec<u8>> {
    let mut command = std::process::Command::new(program);
    crate::platform::hide_console(&mut command);
    let child = tokio::process::Command::from(command)
        .args(args)
        .env_remove("FFREPORT")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    (out.status.success() && out.stdout.len() <= 8 * 1024 * 1024).then_some(out.stdout)
}

/// Reads a video's details. Later parts of a split video use part 1 from the same folder.
pub async fn probe(path: &Path) -> Option<VideoInfo> {
    let name = path.file_name()?.to_str()?.to_string();
    if !is_video(&name) {
        return None;
    }
    let source = match crate::tools::parse_part_name(&name) {
        Some((base, _, count)) => path.with_file_name(format!("{base}.part1-{count}")),
        None => path.to_path_buf(),
    };
    let mut args: Vec<std::ffi::OsString> = INPUT_LIMITS.iter().map(Into::into).collect();
    args.extend(
        [
            "-format_whitelist",
            VIDEO_FORMATS,
            "-show_format",
            "-show_streams",
            "-show_chapters",
            "-of",
            "json",
            "-i",
        ]
        .map(Into::into),
    );
    args.push(source.into());
    let out = run_tool("ffprobe", args).await?;
    parse(
        crate::tools::strip_part_suffix(&name),
        &serde_json::from_slice(&out).ok()?,
    )
}

/// A square thumbnail (0) and a proportional preview (1) as JPEG, for photos and videos.
pub async fn previews(path: &Path) -> Vec<(u8, Vec<u8>)> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let video = is_video(name);
    if !video && !is_photo(name) {
        return Vec::new();
    }
    // A frame a little way in: the first one is often black.
    let seek = match probe(path).await {
        Some(info) if info.seconds > 1.0 => info.seconds * 0.03,
        _ => 0.0,
    };
    let mut out = Vec::new();
    for (kind, filter) in [
        (
            0,
            "scale=240:240:force_original_aspect_ratio=increase,crop=240:240",
        ),
        (
            1,
            "scale='min(1000,iw)':'min(1000,ih)':force_original_aspect_ratio=decrease",
        ),
    ] {
        let mut args: Vec<std::ffi::OsString> = INPUT_LIMITS.iter().map(Into::into).collect();
        args.push("-nostdin".into());
        if seek > 0.0 {
            args.extend(["-ss".into(), format!("{seek:.3}").into()]);
        }
        args.push("-i".into());
        args.push(path.into());
        args.extend(
            [
                "-map",
                "0:v:0",
                "-frames:v",
                "1",
                "-an",
                "-sn",
                "-dn",
                "-map_metadata",
                "-1",
                "-vf",
                filter,
                "-c:v",
                "mjpeg",
                "-pix_fmt",
                "yuvj420p",
                "-q:v",
                "4",
                "-f",
                "image2pipe",
                "pipe:1",
            ]
            .map(Into::into),
        );
        match run_tool("ffmpeg", args).await {
            Some(jpeg) if jpeg.starts_with(&[0xFF, 0xD8]) => out.push((kind, jpeg)),
            _ => return Vec::new(),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_resolutions_like_people_do() {
        for (w, h, want) in [
            (1920, 1080, "1080p"),
            (1920, 800, "1080p"),
            (1080, 1920, "1080p"),
            (3840, 1600, "2160p"),
            (4096, 2160, "2160p"),
            (7680, 4320, "2160p+"),
            (640, 480, "480p"),
            (720, 576, "576p"),
        ] {
            assert_eq!(resolution(w, h).as_deref(), Some(want), "{w}x{h}");
        }
        assert_eq!(resolution(0, 0), None);
    }

    #[test]
    fn builds_badges_and_a_report_without_the_local_path() {
        let data = json!({
            "format": { "filename": "/home/me/secret/film.mkv", "duration": "3725.5", "tags": { "title": "Film" } },
            "streams": [
                { "codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 2160,
                  "avg_frame_rate": "24000/1001", "color_transfer": "smpte2084" },
                { "codec_type": "audio", "codec_name": "eac3", "disposition": { "default": 1, "forced": 0 } },
            ],
        });
        let info = parse("film.mkv", &data).unwrap();
        assert_eq!(info.labels, ["2160p", "HDR10"]);
        assert_eq!(
            info.summary,
            "HEVC, 3840 x 2160, 23.976 fps, HDR10, 1:02:05"
        );
        assert!(info.report.starts_with("[General]\nfilename = film.mkv\n"));
        assert!(
            info.report.contains("[Audio #1]") && info.report.contains("disposition = default")
        );
        assert!(!info.report.contains("secret"));
        assert!(parse("a.mp3", &json!({ "streams": [{ "codec_type": "audio" }] })).is_none());
    }

    #[test]
    fn recognises_media_names_including_split_parts() {
        assert!(is_video("Film.MKV") && is_video("film.mkv.part2-5"));
        assert!(!is_video("film.mkv.txt") && is_photo("a.JPG"));
    }
}
