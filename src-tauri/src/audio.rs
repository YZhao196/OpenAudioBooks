#![allow(dead_code)]
use crate::sanitize::scrub_paths;
use regex::Regex;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::process::Command;

pub fn strip_mp3_tags(buffer: &[u8]) -> &[u8] {
    let mut start = 0usize;
    let mut end = buffer.len();
    if buffer.len() > 10 && &buffer[0..3] == b"ID3" {
        let size = (((buffer[6] & 0x7f) as usize) << 21)
            | (((buffer[7] & 0x7f) as usize) << 14)
            | (((buffer[8] & 0x7f) as usize) << 7)
            | ((buffer[9] & 0x7f) as usize);
        start = 10 + size + if buffer[5] & 0x10 != 0 { 10 } else { 0 };
    }
    if end.saturating_sub(start) >= 128
        && buffer[end - 128] == 0x54
        && buffer[end - 127] == 0x41
        && buffer[end - 126] == 0x47
    {
        end -= 128;
    }
    if start != 0 || end != buffer.len() {
        if start > end || start > buffer.len() {
            return &[];
        }
        &buffer[start..end]
    } else {
        buffer
    }
}

pub fn concat_mp3(buffers: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for b in buffers {
        if !b.is_empty() {
            out.extend_from_slice(strip_mp3_tags(b));
        }
    }
    out
}

pub fn slug(value: &str) -> String {
    static NON_ALNUM: OnceLock<Regex> = OnceLock::new();
    let re = NON_ALNUM.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap());
    let lower = if value.is_empty() { "chapter".to_string() } else { value.to_lowercase() };
    let replaced = re.replace_all(&lower, "-");
    let trimmed = replaced.trim_matches('-');
    let cut: String = trimmed.chars().take(48).collect();
    if cut.is_empty() {
        "chapter".to_string()
    } else {
        cut
    }
}

const V1L1: [usize; 16] = [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0];
const V1L2: [usize; 16] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0];
const V1L3: [usize; 16] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
const V2L1: [usize; 16] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0];
const V2L2: [usize; 16] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0];

// Sums MPEG audio frames. Used for chapter offsets in the word timeline and
// for real durations in the UI, without shelling out to ffprobe.
pub fn mp3_duration(buffer: &[u8]) -> f64 {
    if buffer.len() < 4 {
        return 0.0;
    }
    let mut offset = 0usize;
    if &buffer[0..3] == b"ID3" {
        let size = (((buffer[6] & 0x7f) as usize) << 21)
            | (((buffer[7] & 0x7f) as usize) << 14)
            | (((buffer[8] & 0x7f) as usize) << 7)
            | ((buffer[9] & 0x7f) as usize);
        offset = 10 + size + if buffer[5] & 0x10 != 0 { 10 } else { 0 };
    }
    let mut samples: u64 = 0;
    let mut sample_rate: usize = 0;
    let mut guard = 0;
    let end = buffer
        .len()
        .saturating_sub(if buffer.len() >= 128 && buffer[buffer.len() - 128] == 0x54 { 128 } else { 0 });

    while offset + 4 <= end && guard < 2_000_000 {
        guard += 1;
        if buffer[offset] != 0xff || (buffer[offset + 1] & 0xe0) != 0xe0 {
            offset += 1;
            continue;
        }
        let version_bits = (buffer[offset + 1] >> 3) & 3;
        let layer_bits = (buffer[offset + 1] >> 1) & 3;
        let bitrate_index = ((buffer[offset + 2] >> 4) & 0x0f) as usize;
        let rate_index = ((buffer[offset + 2] >> 2) & 3) as usize;
        let padding = ((buffer[offset + 2] >> 1) & 1) as usize;
        if version_bits == 1 || layer_bits == 0 || bitrate_index == 0 || bitrate_index == 15 || rate_index == 3 {
            offset += 1;
            continue;
        }
        let rates: [usize; 3] = match version_bits {
            3 => [44100, 48000, 32000],
            2 => [22050, 24000, 16000],
            0 => [11025, 12000, 8000],
            _ => {
                offset += 1;
                continue;
            }
        };
        sample_rate = rates[rate_index];
        let (bitrate, frame_length, frame_samples): (usize, usize, u64) = if version_bits == 3 {
            let bitrate = match layer_bits {
                3 => V1L1[bitrate_index],
                2 => V1L2[bitrate_index],
                _ => V1L3[bitrate_index],
            };
            let frame_samples = if layer_bits == 3 { 384 } else { 1152 };
            let frame_length = if layer_bits == 3 {
                ((12 * bitrate * 1000) / sample_rate + padding) * 4
            } else {
                (144 * bitrate * 1000) / sample_rate + padding
            };
            (bitrate, frame_length, frame_samples)
        } else {
            let bitrate = if layer_bits == 3 { V2L1[bitrate_index] } else { V2L2[bitrate_index] };
            let frame_samples: u64 = if layer_bits == 3 {
                384
            } else if layer_bits == 2 {
                1152
            } else {
                576
            };
            let frame_length = if layer_bits == 3 {
                ((12 * bitrate * 1000) / sample_rate + padding) * 4
            } else {
                let factor = if layer_bits == 2 { 144 } else { 72 };
                (factor * bitrate * 1000) / sample_rate + padding
            };
            (bitrate, frame_length, frame_samples)
        };
        if bitrate == 0 || frame_length < 4 {
            offset += 1;
            continue;
        }
        samples += frame_samples;
        offset += frame_length;
    }
    if sample_rate == 0 {
        0.0
    } else {
        samples as f64 / sample_rate as f64
    }
}

pub fn build_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;
    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, buffer) in entries {
            let mut final_name = name.clone();
            if used.contains(&final_name) {
                let suffix = used.len();
                final_name = match final_name.rfind('.') {
                    Some(dot) if dot > 0 => {
                        format!("{}-{}{}", &final_name[..dot], suffix, &final_name[dot..])
                    }
                    _ => format!("{final_name}-{suffix}"),
                };
            }
            used.insert(final_name.clone());
            let _ = zip.start_file(final_name, options);
            let _ = zip.write_all(buffer);
        }
        let _ = zip.finish();
    }
    cursor.into_inner()
}

pub struct ParsedWav<'a> {
    pub pcm: &'a [u8],
    pub channels: u16,
    pub sample_rate: u32,
    pub bits: u16,
}

pub fn parse_wav(buffer: &[u8]) -> Result<ParsedWav<'_>, String> {
    if buffer.len() < 44 || &buffer[0..4] != b"RIFF" || &buffer[8..12] != b"WAVE" {
        return Err("Kokoro returned an invalid WAV file.".into());
    }
    let mut offset = 12usize;
    let mut format: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<&[u8]> = None;
    while offset + 8 <= buffer.len() {
        let id = &buffer[offset..offset + 4];
        let size = u32::from_le_bytes(buffer[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let start = offset + 8;
        if id == b"fmt " && start + 16 <= buffer.len() {
            format = Some((
                u16::from_le_bytes(buffer[start..start + 2].try_into().unwrap()),
                u16::from_le_bytes(buffer[start + 2..start + 4].try_into().unwrap()),
                u32::from_le_bytes(buffer[start + 4..start + 8].try_into().unwrap()),
                u16::from_le_bytes(buffer[start + 14..start + 16].try_into().unwrap()),
            ));
        } else if id == b"data" {
            let end = buffer.len().min(start.saturating_add(size));
            data = Some(&buffer[start..end]);
        }
        offset = start.saturating_add(size).saturating_add(size & 1);
    }
    let (format_tag, channels, sample_rate, bits) = format.ok_or("Kokoro returned a WAV without audio data.")?;
    let pcm = data.ok_or("Kokoro returned a WAV without audio data.")?;
    if format_tag != 1 || bits != 16 {
        return Err("Kokoro returned a WAV format this app cannot read (expected 16-bit PCM).".into());
    }
    Ok(ParsedWav { pcm, channels, sample_rate, bits })
}

pub fn pcm_to_wav(pcm: &[u8], sample_rate: u32, channels: u16, bits: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + pcm.len());
    let byte_rate = sample_rate * channels as u32 * (bits as u32 / 8);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36u32.wrapping_add(pcm.len() as u32)).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(channels * (bits / 8)).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// ffmpeg without a console window popping up on Windows.
fn ffmpeg_command(ffmpeg: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(ffmpeg);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command
}

async fn run_ffmpeg(ffmpeg: &str, args: &[String]) -> Result<(), String> {
    let output = ffmpeg_command(ffmpeg)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|error| scrub_paths(&error.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let message = if stderr.is_empty() { format!("ffmpeg exited with {}", output.status) } else { stderr };
        return Err(scrub_paths(&message));
    }
    Ok(())
}

pub async fn encode_mp3(ffmpeg: &str, wav_path: &Path, mp3_path: &Path) -> Result<(), String> {
    let args = vec![
        "-y".into(),
        "-v".into(),
        "error".into(),
        "-i".into(),
        wav_path.to_string_lossy().to_string(),
        "-codec:a".into(),
        "libmp3lame".into(),
        "-b:a".into(),
        "96k".into(),
        mp3_path.to_string_lossy().to_string(),
    ];
    run_ffmpeg(ffmpeg, &args).await
}

pub async fn encode_pcm_to_mp3(
    ffmpeg: &str,
    pcm_path: &Path,
    mp3_path: &Path,
    sample_rate: u32,
    channels: u16,
) -> Result<(), String> {
    let args = vec![
        "-y".into(),
        "-v".into(),
        "error".into(),
        "-f".into(),
        "s16le".into(),
        "-ar".into(),
        sample_rate.to_string(),
        "-ac".into(),
        channels.to_string(),
        "-i".into(),
        pcm_path.to_string_lossy().to_string(),
        "-codec:a".into(),
        "libmp3lame".into(),
        "-b:a".into(),
        "96k".into(),
        mp3_path.to_string_lossy().to_string(),
    ];
    run_ffmpeg(ffmpeg, &args).await
}

pub async fn ffmpeg_available(ffmpeg: &str) -> bool {
    ffmpeg_command(ffmpeg)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_tags_and_computes_duration() {
        // Minimal MPEG1 Layer III 128kbps 44.1kHz frames.
        let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
        frame.extend(vec![0u8; 413]);
        let data = [frame.clone(), frame.clone()].concat();
        let dur = mp3_duration(&data);
        assert!((dur - (2.0 * 1152.0 / 44100.0)).abs() < 1e-6);
        let mut tagged = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        tagged.extend_from_slice(&data);
        assert_eq!(strip_mp3_tags(&tagged), &data[..]);
    }

    #[test]
    fn wav_roundtrip() {
        let pcm = vec![0u8, 1, 2, 3, 4, 5, 6, 7];
        let wav = pcm_to_wav(&pcm, 24000, 1, 16);
        let parsed = parse_wav(&wav).unwrap();
        assert_eq!(parsed.pcm, pcm.as_slice());
        assert_eq!(parsed.sample_rate, 24000);
        assert_eq!(parsed.channels, 1);
        assert_eq!(parsed.bits, 16);
    }

    #[test]
    fn slugifies_titles() {
        assert_eq!(slug("Chapter 1: The Beginning!"), "chapter-1-the-beginning");
        assert_eq!(slug(""), "chapter");
    }
}
