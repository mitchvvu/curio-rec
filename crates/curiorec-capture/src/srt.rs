//! SubRip (`.srt`) subtitles.
//!
//! Cue timecodes are kept in milliseconds from the recording start, the same clock as frames,
//! cursor samples and zoom segments. Only plain text is kept; SRT formatting must survive a
//! round trip, so a line of `{\an8}` or `<i>` markup stays in the text.

use serde::{Deserialize, Serialize};

/// One subtitle block in recording time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleCue {
    pub id: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// Parse a SubRip document. Unknown blocks are skipped; BOM, `\r\n` and `\r` line endings are
/// accepted, and so are both `00:00:01,000` and `00:00:01.000` timecodes.
pub fn parse_srt(input: &str) -> Vec<SubtitleCue> {
    let text = input
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let lines: Vec<&str> = text.lines().collect();
    let mut cues = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index].trim();
        if line.is_empty() {
            index += 1;
            continue;
        }

        // A cue starts either with the timing line or with a numeric index followed by it. If the
        // line is neither, scan ahead for the next timing line instead of losing the whole block.
        let (timing, mut cursor) = if line.contains("-->") {
            (line, index + 1)
        } else {
            match lines[index + 1..]
                .iter()
                .position(|candidate| candidate.contains("-->"))
            {
                Some(offset) => (lines[index + 1 + offset].trim(), index + 2 + offset),
                None => break,
            }
        };

        let Some((start_ms, end_ms)) = parse_time_range(timing) else {
            index = cursor;
            continue;
        };

        let mut body = Vec::new();
        while cursor < lines.len() {
            let candidate = lines[cursor];
            if candidate.trim().is_empty() {
                cursor += 1;
                break;
            }
            // Some files omit the blank separator between cues.
            if candidate.contains("-->") {
                break;
            }
            body.push(candidate.trim_end().to_string());
            cursor += 1;
        }

        index = cursor;
        let text = body.join("\n");
        if end_ms > start_ms && !text.trim().is_empty() {
            cues.push(SubtitleCue {
                id: cues.len() as u32 + 1,
                start_ms,
                end_ms,
                text,
            });
        }
    }

    cues
}

/// Write cues as SRT. `offset_ms` is added to every timecode, so passing the negative trim start
/// produces timecodes relative to an exported clip.
pub fn format_srt(cues: &[SubtitleCue], offset_ms: i64) -> String {
    let mut ordered: Vec<&SubtitleCue> = cues.iter().collect();
    ordered.sort_by_key(|cue| cue.start_ms);

    let mut out = String::new();
    let mut number = 1;
    for cue in ordered {
        let start = cue.start_ms as i64 + offset_ms;
        let end = cue.end_ms as i64 + offset_ms;
        if end <= 0 {
            continue;
        }
        let start = start.max(0) as u64;
        let end = end.max(start as i64 + 1) as u64;
        out.push_str(&number.to_string());
        out.push('\n');
        out.push_str(&format_timecode(start));
        out.push_str(" --> ");
        out.push_str(&format_timecode(end));
        out.push('\n');
        out.push_str(cue.text.trim_end());
        out.push_str("\n\n");
        number += 1;
    }
    out
}

fn parse_time_range(line: &str) -> Option<(u64, u64)> {
    let (left, right) = line.split_once("-->")?;
    let start = parse_timecode(left)?;
    let end = parse_timecode(right.split_whitespace().next()?)?;
    (end > start).then_some((start, end))
}

fn parse_timecode(value: &str) -> Option<u64> {
    let value = value.trim();
    let (clock, fraction) = match value.split_once(',') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => match value.split_once('.') {
            Some((clock, fraction)) => (clock, Some(fraction)),
            None => (value, None),
        },
    };

    let mut parts = clock.split(':');
    let first = parts.next()?;
    let second = parts.next()?;
    let (hours, minutes, seconds) = match parts.next() {
        Some(seconds) => (
            first.parse::<u64>().ok()?,
            second.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        None => (0, first.parse::<u64>().ok()?, second.parse::<u64>().ok()?),
    };

    let millis = match fraction {
        Some(fraction) => {
            let digits: String = fraction
                .chars()
                .take(3)
                .filter(char::is_ascii_digit)
                .collect();
            if digits.is_empty() {
                0
            } else {
                digits
                    .parse::<u64>()
                    .ok()
                    .map(|value| value * 10u64.pow((3 - digits.len()) as u32))?
            }
        }
        None => 0,
    };

    Some(((hours * 60 + minutes) * 60 + seconds) * 1000 + millis)
}

fn format_timecode(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms % 3_600_000) / 60_000;
    let seconds = (ms % 60_000) / 1000;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02},{millis:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_indexed_blocks_with_bom_and_crlf() {
        let input = "\u{feff}1\r\n00:00:01,250 --> 00:00:03,000\r\nHello\r\nworld\r\n\r\n2\r\n00:00:04.5 --> 00:00:06.000\r\nSecond cue\r\n";
        let cues = parse_srt(input);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start_ms, 1_250);
        assert_eq!(cues[0].end_ms, 3_000);
        assert_eq!(cues[0].text, "Hello\nworld");
        assert_eq!(cues[1].start_ms, 4_500);
        assert_eq!(cues[1].text, "Second cue");
    }

    #[test]
    fn accepts_timecodes_without_an_index() {
        let cues = parse_srt("00:00:02,000 --> 00:00:04,500\nJust text\n");
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].start_ms, 2_000);
        assert_eq!(cues[0].end_ms, 4_500);
    }

    #[test]
    fn formats_with_an_offset_and_drops_negative_ranges() {
        let cues = vec![
            SubtitleCue {
                id: 2,
                start_ms: 5_000,
                end_ms: 7_250,
                text: "Later".into(),
            },
            SubtitleCue {
                id: 1,
                start_ms: 1_000,
                end_ms: 900,
                text: "Invalid".into(),
            },
        ];
        let srt = format_srt(&cues, -2_000);
        assert_eq!(srt, "1\n00:00:03,000 --> 00:00:05,250\nLater\n\n");
    }
}
