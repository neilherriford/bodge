use crate::align::tokens;
use crate::diff::change_blocks;
use colored::{Color, Colorize};

pub const MINIMUM_CONTEXT_CHARACTERS: u64 = 5;
pub const DEFAULT_CONTEXT_CHARACTERS: u64 = 15;
const ELLIPSIS: &str = "…";
const STRAY_TAB_MARKER: &str = "→   ";
const MINIMUM_PADDING_SPACES: usize = 2;
const MAXIMUM_TABLE_CELLS: usize = 4_000_000;

pub struct Options {
    pub context: Option<u64>,
    pub show_whitespace: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum SegmentKind {
    Common,
    Changed,
    Padding,
    Omitted,
}

#[derive(Clone, Debug)]
struct Segment {
    text: String,
    kind: SegmentKind,
}

struct CommonRun {
    removed_start: usize,
    added_start: usize,
    length: usize,
}

fn is_removal(line: &str) -> bool {
    line.starts_with('-') && !line.starts_with("--- ")
}

fn is_addition(line: &str) -> bool {
    line.starts_with('+') && !line.starts_with("+++ ")
}

fn common_prefix_length(first: &[char], second: &[char]) -> usize {
    first
        .iter()
        .zip(second)
        .take_while(|(first_character, second_character)| first_character == second_character)
        .count()
}

fn common_suffix_length(first: &[char], second: &[char]) -> usize {
    first
        .iter()
        .rev()
        .zip(second.iter().rev())
        .take_while(|(first_character, second_character)| first_character == second_character)
        .count()
}

fn matched_middle_pairs(removed: &[char], added: &[char]) -> Vec<(usize, usize)> {
    let removed_length = removed.len();
    let added_length = added.len();
    let row_width = added_length + 1;
    if removed_length * added_length > MAXIMUM_TABLE_CELLS {
        return Vec::new();
    }

    let mut longest_common = vec![0u32; (removed_length + 1) * row_width];
    for removed_index in (0..removed_length).rev() {
        for added_index in (0..added_length).rev() {
            longest_common[removed_index * row_width + added_index] =
                if removed[removed_index] == added[added_index] {
                    longest_common[(removed_index + 1) * row_width + added_index + 1] + 1
                } else {
                    longest_common[(removed_index + 1) * row_width + added_index]
                        .max(longest_common[removed_index * row_width + added_index + 1])
                };
        }
    }

    let mut result = Vec::new();
    let mut removed_index = 0;
    let mut added_index = 0;
    while removed_index < removed_length && added_index < added_length {
        if removed[removed_index] == added[added_index] {
            result.push((removed_index, added_index));
            removed_index += 1;
            added_index += 1;
        } else if longest_common[(removed_index + 1) * row_width + added_index]
            >= longest_common[removed_index * row_width + added_index + 1]
        {
            removed_index += 1;
        } else {
            added_index += 1;
        }
    }
    result
}

fn matched_pairs(removed: &[char], added: &[char]) -> Vec<(usize, usize)> {
    let prefix_length = common_prefix_length(removed, added);
    let suffix_length = common_suffix_length(&removed[prefix_length..], &added[prefix_length..]);
    let middle_removed = &removed[prefix_length..removed.len() - suffix_length];
    let middle_added = &added[prefix_length..added.len() - suffix_length];

    let mut result: Vec<(usize, usize)> = (0..prefix_length).map(|index| (index, index)).collect();
    result.extend(
        matched_middle_pairs(middle_removed, middle_added)
            .into_iter()
            .map(|(removed_index, added_index)| {
                (removed_index + prefix_length, added_index + prefix_length)
            }),
    );
    result.extend((0..suffix_length).map(|offset| {
        (
            removed.len() - suffix_length + offset,
            added.len() - suffix_length + offset,
        )
    }));
    result
}

fn runs_from_pairs(pairs: Vec<(usize, usize)>) -> Vec<CommonRun> {
    let mut result: Vec<CommonRun> = Vec::new();
    for (removed_index, added_index) in pairs {
        match result.last_mut() {
            Some(run)
                if run.removed_start + run.length == removed_index
                    && run.added_start + run.length == added_index =>
            {
                run.length += 1;
            }
            _ => result.push(CommonRun {
                removed_start: removed_index,
                added_start: added_index,
                length: 1,
            }),
        }
    }
    result
}

fn kept_indexes(padding: &[bool]) -> Vec<usize> {
    (0..padding.len())
        .filter(|index| !padding[*index])
        .collect()
}

fn common_runs(
    removed: &[char],
    added: &[char],
    removed_padding: &[bool],
    added_padding: &[bool],
) -> Vec<CommonRun> {
    let removed_indexes = kept_indexes(removed_padding);
    let added_indexes = kept_indexes(added_padding);
    let removed_kept: Vec<char> = removed_indexes
        .iter()
        .map(|index| removed[*index])
        .collect();
    let added_kept: Vec<char> = added_indexes.iter().map(|index| added[*index]).collect();

    let pairs = matched_pairs(&removed_kept, &added_kept)
        .into_iter()
        .map(|(removed_index, added_index)| {
            (removed_indexes[removed_index], added_indexes[added_index])
        })
        .collect();
    runs_from_pairs(pairs)
}

fn token_offsets(tokens: &[&str]) -> Vec<usize> {
    let mut result = vec![0];
    for token in tokens {
        result.push(result.last().copied().unwrap_or(0) + token.chars().count());
    }
    result
}

fn trailing_space_count(characters: &[char]) -> usize {
    characters
        .iter()
        .rev()
        .take_while(|character| **character == ' ')
        .count()
}

fn padding_flags(removed: &[char], added: &[char]) -> (Vec<bool>, Vec<bool>) {
    let removed_text: String = removed.iter().collect();
    let added_text: String = added.iter().collect();
    let removed_tokens = tokens(&removed_text);
    let added_tokens = tokens(&added_text);
    let removed_offsets = token_offsets(&removed_tokens);
    let added_offsets = token_offsets(&added_tokens);
    let mut removed_flags = vec![false; removed.len()];
    let mut added_flags = vec![false; added.len()];

    for block in change_blocks(&removed_tokens, &added_tokens) {
        let removed_range = removed_offsets[block.old_start]..removed_offsets[block.old_end];
        let added_range = added_offsets[block.new_start]..added_offsets[block.new_end];
        if removed_range.len() != added_range.len() || removed_range.is_empty() {
            continue;
        }

        let removed_has_text = removed[removed_range.clone()]
            .iter()
            .any(|character| !character.is_whitespace());
        let added_has_text = added[added_range.clone()]
            .iter()
            .any(|character| !character.is_whitespace());
        if !removed_has_text && !added_has_text {
            continue;
        }

        let removed_trailing = trailing_space_count(&removed[removed_range.clone()]);
        let added_trailing = trailing_space_count(&added[added_range.clone()]);
        let shared = removed_trailing.min(added_trailing);
        let removed_padding =
            if added_has_text && removed_trailing - shared >= MINIMUM_PADDING_SPACES {
                removed_trailing - shared
            } else {
                0
            };
        let added_padding = if removed_has_text && added_trailing - shared >= MINIMUM_PADDING_SPACES
        {
            added_trailing - shared
        } else {
            0
        };
        let removed_start = removed_range.end - removed_trailing;
        let added_start = added_range.end - added_trailing;
        removed_flags[removed_start..removed_start + removed_padding].fill(true);
        added_flags[added_start..added_start + added_padding].fill(true);
    }
    (removed_flags, added_flags)
}

fn segment(characters: &[char], kind: SegmentKind) -> Segment {
    Segment {
        text: characters.iter().collect(),
        kind,
    }
}

fn omitted_segment() -> Segment {
    Segment {
        text: ELLIPSIS.to_string(),
        kind: SegmentKind::Omitted,
    }
}

fn shorten_common_text(
    text: &[char],
    is_leading: bool,
    is_trailing: bool,
    context_characters: Option<usize>,
) -> Vec<Segment> {
    let length = text.len();
    let common = |characters: &[char]| segment(characters, SegmentKind::Common);
    let Some(context_characters) = context_characters else {
        return vec![common(text)];
    };

    if is_leading && length > context_characters {
        vec![
            omitted_segment(),
            common(&text[length - context_characters..]),
        ]
    } else if is_trailing && length > context_characters {
        vec![common(&text[..context_characters]), omitted_segment()]
    } else if !is_leading && !is_trailing && length > 2 * context_characters {
        vec![
            common(&text[..context_characters]),
            omitted_segment(),
            common(&text[length - context_characters..]),
        ]
    } else {
        vec![common(text)]
    }
}

fn gap_segments(gap: &[char], padding: &[bool]) -> Vec<Segment> {
    let mut result = Vec::new();
    let mut start = 0;
    while start < gap.len() {
        let is_padding = padding[start];
        let mut end = start;
        while end < gap.len() && padding[end] == is_padding {
            end += 1;
        }
        let kind = if is_padding {
            SegmentKind::Padding
        } else {
            SegmentKind::Changed
        };
        result.push(segment(&gap[start..end], kind));
        start = end;
    }
    result
}

fn pair_segments(
    removed: &[char],
    added: &[char],
    context_characters: Option<usize>,
) -> (Vec<Segment>, Vec<Segment>) {
    let (removed_padding, added_padding) = padding_flags(removed, added);
    let mut removed_segments = Vec::new();
    let mut added_segments = Vec::new();
    let mut removed_position = 0;
    let mut added_position = 0;

    for run in common_runs(removed, added, &removed_padding, &added_padding) {
        removed_segments.extend(gap_segments(
            &removed[removed_position..run.removed_start],
            &removed_padding[removed_position..run.removed_start],
        ));
        added_segments.extend(gap_segments(
            &added[added_position..run.added_start],
            &added_padding[added_position..run.added_start],
        ));
        let is_leading = run.removed_start == 0 && run.added_start == 0;
        let is_trailing = run.removed_start + run.length == removed.len()
            && run.added_start + run.length == added.len();
        let common_segments = shorten_common_text(
            &removed[run.removed_start..run.removed_start + run.length],
            is_leading,
            is_trailing,
            context_characters,
        );
        removed_segments.extend(common_segments.clone());
        added_segments.extend(common_segments);
        removed_position = run.removed_start + run.length;
        added_position = run.added_start + run.length;
    }
    removed_segments.extend(gap_segments(
        &removed[removed_position..],
        &removed_padding[removed_position..],
    ));
    added_segments.extend(gap_segments(
        &added[added_position..],
        &added_padding[added_position..],
    ));

    (removed_segments, added_segments)
}

fn mark_whitespace(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            ' ' => '·',
            '\t' => '→',
            other => other,
        })
        .collect()
}

fn changed_text(segment: &Segment, show_whitespace: bool) -> String {
    if show_whitespace {
        mark_whitespace(&segment.text)
    } else {
        segment.text.clone()
    }
}

fn plain_line(marker: char, segments: &[Segment], show_whitespace: bool) -> String {
    let mut result = marker.to_string();
    for segment in segments {
        if segment.kind == SegmentKind::Changed {
            result.push_str(&changed_text(segment, show_whitespace));
        } else {
            result.push_str(&segment.text);
        }
    }
    result
}

fn highlight_stray_whitespace(
    text: &str,
    color: Color,
    is_dimmed: bool,
    is_line_end: bool,
) -> String {
    let body = if is_line_end { text.trim_end() } else { text };
    let mut result = String::new();
    let mut pending_text = String::new();

    let style = |text: &str| {
        let styled = text.color(color);
        if is_dimmed {
            styled.dimmed().to_string()
        } else {
            styled.to_string()
        }
    };

    for character in body.chars() {
        if character == '\t' {
            if !pending_text.is_empty() {
                result.push_str(&style(&pending_text));
                pending_text.clear();
            }
            result.push_str(&STRAY_TAB_MARKER.black().on_yellow().to_string());
        } else {
            pending_text.push(character);
        }
    }
    if !pending_text.is_empty() {
        result.push_str(&style(&pending_text));
    }

    let trailing_whitespace = &text[body.len()..];
    if !trailing_whitespace.is_empty() {
        result.push_str(
            &trailing_whitespace
                .replace('\t', STRAY_TAB_MARKER)
                .black()
                .on_yellow()
                .to_string(),
        );
    }
    result
}

fn colored_line(marker: char, segments: &[Segment], color: Color, show_whitespace: bool) -> String {
    let mut result = marker.to_string().color(color).to_string();
    let last_index = segments.len().saturating_sub(1);

    for (index, segment) in segments.iter().enumerate() {
        let styled = match segment.kind {
            SegmentKind::Changed => changed_text(segment, show_whitespace)
                .black()
                .on_color(color)
                .to_string(),
            SegmentKind::Padding => segment.text.color(color).dimmed().to_string(),
            SegmentKind::Omitted => segment.text.cyan().to_string(),
            SegmentKind::Common => {
                highlight_stray_whitespace(&segment.text, color, true, index == last_index)
            }
        };
        result.push_str(&styled);
    }
    result
}

fn colorize_lone_line(line: &str) -> String {
    if line.starts_with("+++ ") || line.starts_with("--- ") {
        line.bold().to_string()
    } else if line.starts_with("@@") {
        line.cyan().to_string()
    } else if let Some(removed_text) = line.strip_prefix('-') {
        format!(
            "{}{}",
            "-".red(),
            highlight_stray_whitespace(removed_text, Color::Red, false, true)
        )
    } else if let Some(added_text) = line.strip_prefix('+') {
        format!(
            "{}{}",
            "+".green(),
            highlight_stray_whitespace(added_text, Color::Green, false, true)
        )
    } else {
        line.to_string()
    }
}

pub fn render(output: &str, options: &Options, use_color: bool) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let context_characters = options.context.map(|characters| characters as usize);
    let mut result = String::new();
    let mut index = 0;

    while index < lines.len() {
        let is_pair =
            index + 1 < lines.len() && is_removal(lines[index]) && is_addition(lines[index + 1]);
        if is_pair {
            let removed: Vec<char> = lines[index][1..].chars().collect();
            let added: Vec<char> = lines[index + 1][1..].chars().collect();
            let (removed_segments, added_segments) =
                pair_segments(&removed, &added, context_characters);
            if use_color {
                result.push_str(&colored_line(
                    '-',
                    &removed_segments,
                    Color::Red,
                    options.show_whitespace,
                ));
                result.push('\n');
                result.push_str(&colored_line(
                    '+',
                    &added_segments,
                    Color::Green,
                    options.show_whitespace,
                ));
            } else {
                result.push_str(&plain_line('-', &removed_segments, options.show_whitespace));
                result.push('\n');
                result.push_str(&plain_line('+', &added_segments, options.show_whitespace));
            }
            result.push('\n');
            index += 2;
        } else {
            if use_color {
                result.push_str(&colorize_lone_line(lines[index]));
            } else {
                result.push_str(lines[index]);
            }
            result.push('\n');
            index += 1;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trim_context(output: &str, context_characters: u64) -> String {
        let options = Options {
            context: Some(context_characters),
            show_whitespace: false,
        };
        render(output, &options, false)
    }

    fn focus(output: &str) -> String {
        trim_context(output, DEFAULT_CONTEXT_CHARACTERS)
    }

    static COLOR_OVERRIDE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn with_color_override<T>(enabled: bool, action: impl FnOnce() -> T) -> T {
        let _guard = COLOR_OVERRIDE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        colored::control::set_override(enabled);
        let result = action();
        colored::control::unset_override();
        result
    }

    fn render_colored(output: &str, options: &Options) -> String {
        with_color_override(true, || render(output, options, true))
    }

    fn render_with(output: &str, context: Option<u64>, show_whitespace: bool) -> String {
        render(
            output,
            &Options {
                context,
                show_whitespace,
            },
            false,
        )
    }

    fn aligned(old_line: &str, new_line: &str) -> String {
        let (old_aligned, new_aligned) = crate::align::align(old_line, new_line);
        format!("-{old_aligned}\n+{new_aligned}\n")
    }

    fn characters(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    #[test]
    fn omits_long_context_between_multiple_changes() {
        let middle = "m".repeat(40);
        let input = format!(
            "-aaaaaaaaaaaaaaaaaaaaXX{middle}Y{middle}ZZbbbbbbbbbbbbbbbbbbbb\n+aaaaaaaaaaaaaaaaaaaaxx{middle}y{middle}zzbbbbbbbbbbbbbbbbbbbb\n"
        );
        let result = trim_context(&input, 5);
        assert_eq!(
            result,
            "-…aaaaaXXmmmmm…mmmmmYmmmmm…mmmmmZZbbbbb…\n+…aaaaaxxmmmmm…mmmmmymmmmm…mmmmmzzbbbbb…\n"
        );
    }

    #[test]
    fn keeps_short_context_between_multiple_changes() {
        let result = focus("-aXbbbbbbbbbYccc\n+aPbbbbbbbbbQccc\n");
        assert_eq!(result, "-aXbbbbbbbbbYccc\n+aPbbbbbbbbbQccc\n");
    }

    #[test]
    fn handles_the_multiple_change_prose_example() {
        let removed = "-… technical work  and review PRs, perform QA and unblock engineers.  I designed the fulfillment system and lab partner API for quip's first custom oral appliance, and I kept reliability visible with Datadog metrics and alerts so the team hears about problems early.  I use Claude Code every day, and have built MCP servers with access control and privacy in mind  and I'd like t…";
        let added = "+… technical work: I   review PRs, perform QA and unblock engineers.  I designed the fulfillment system and lab partner API for quip's first custom oral appliance, and I kept reliability visible with Datadog metrics and alerts so the team hears about problems early.  I use Claude Code every day  and have built MCP servers with access control and privacy in mind, and I'd like t…";
        let result = focus(&format!("{removed}\n{added}\n"));
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].len() < removed.len() / 2, "{result}");
        assert!(lines[0].contains("technical work  and review"), "{result}");
        assert!(lines[1].contains("technical work: I   review"), "{result}");
        assert!(lines[0].contains("every day, and have built"), "{result}");
        assert!(lines[1].contains("every day  and have built"), "{result}");
        assert!(lines[0].contains("in mind  and I"), "{result}");
        assert!(lines[1].contains("in mind, and I"), "{result}");
    }

    #[test]
    fn falls_back_to_one_changed_region_for_enormous_lines() {
        let long_text = "a".repeat(3000);
        let input = format!("-{long_text}X{long_text}\n+{long_text}Y{long_text}\n");
        let result = trim_context(&input, 5);
        assert_eq!(result, "-…aaaaaXaaaaa…\n+…aaaaaYaaaaa…\n");
    }

    #[test]
    fn rendering_without_options_returns_the_input() {
        let input = "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-one two  three\n+one 2   three\n-lone\n";
        assert_eq!(render_with(input, None, false), input);
    }

    #[test]
    fn show_whitespace_marks_only_changed_whitespace() {
        let result = render_with("-day, and  end\n+day  and end\n", None, true);
        assert_eq!(result, "-day, and· end\n+day ·and end\n");
    }

    #[test]
    fn padding_flags_mark_the_extra_spaces_after_a_shorter_word() {
        let removed = characters("the best         of");
        let added = characters("the most tubular of");
        let (removed_flags, added_flags) = padding_flags(&removed, &added);
        let flagged: String = removed
            .iter()
            .zip(&removed_flags)
            .filter(|(_, flag)| **flag)
            .map(|(character, _)| *character)
            .collect();
        assert_eq!(flagged, " ".repeat(8));
        assert!(added_flags.iter().all(|flag| !flag));
    }

    #[test]
    fn padding_flags_ignore_whitespace_only_changes() {
        let (removed_flags, added_flags) =
            padding_flags(&characters("Ruby,  Rust"), &characters("Ruby, Rust"));
        assert!(removed_flags.iter().all(|flag| !flag));
        assert!(added_flags.iter().all(|flag| !flag));
    }

    #[test]
    fn whitespace_only_change_is_shown_as_a_change() {
        let result = render_with(&aligned("Ruby,  Rust", "Ruby, Rust"), None, true);
        assert_eq!(result, "-Ruby, ·Rust\n+Ruby, Rust\n");
    }

    #[test]
    fn a_single_extra_space_is_shown_rather_than_hidden_as_padding() {
        let result = render_with("-day, and x\n+day  and x\n", None, true);
        assert_eq!(result, "-day, and x\n+day· and x\n");
    }

    #[test]
    fn long_padding_is_not_marked_as_whitespace() {
        let input = aligned("one two three four five six seven eight", "one eight");
        let result = render_with(&input, None, true);
        assert!(!result.lines().nth(1).unwrap().contains('·'), "{result}");
    }

    #[test]
    fn padding_after_a_shorter_word_is_not_marked_as_whitespace() {
        let input = aligned("the best of", "the most tubular of");
        let result = render_with(&input, None, true);
        assert!(!result.lines().next().unwrap().contains('·'), "{result}");
    }

    #[test]
    fn show_whitespace_marks_tabs() {
        let result = render_with("-a\tb\n+a b\n", None, true);
        assert_eq!(result, "-a→b\n+a·b\n");
    }

    #[test]
    fn colored_output_gives_changed_text_a_background() {
        let result = render_colored(
            "-one two three\n+one 2   three\n",
            &Options {
                context: None,
                show_whitespace: false,
            },
        );
        assert!(result.contains("\x1b[41;30m"), "{result:?}");
        assert!(result.contains("\x1b[42;30m"), "{result:?}");
    }

    #[test]
    fn colored_output_dims_unchanged_text() {
        let result = render_colored(
            "-one two three\n+one 2   three\n",
            &Options {
                context: None,
                show_whitespace: false,
            },
        );
        assert!(result.contains("\x1b[2;31mone"), "{result:?}");
    }

    #[test]
    fn colored_whitespace_only_change_is_visible_as_a_block() {
        let result = render_colored(
            "-a b\n+a  b\n",
            &Options {
                context: None,
                show_whitespace: false,
            },
        );
        assert!(result.contains("\x1b[42;30m \x1b[0m"), "{result:?}");
    }

    #[test]
    fn colored_output_colors_headers_and_hunks() {
        let result = render_colored(
            "--- a/f\n+++ b/f\n@@ -1 +1 @@\n",
            &Options {
                context: None,
                show_whitespace: false,
            },
        );
        assert!(result.contains("\x1b[1m--- a/f\x1b[0m"), "{result:?}");
        assert!(result.contains("\x1b[1m+++ b/f\x1b[0m"), "{result:?}");
        assert!(result.contains("\x1b[36m@@ -1 +1 @@\x1b[0m"), "{result:?}");
    }

    #[test]
    fn colored_lone_lines_use_plain_line_colors() {
        let result = render_colored(
            "-gone\n+new\n-other\n",
            &Options {
                context: None,
                show_whitespace: false,
            },
        );
        assert!(result.contains("\x1b[31mother\x1b[0m"), "{result:?}");
    }

    #[test]
    fn colored_stray_trailing_whitespace_is_highlighted_yellow() {
        let result = render_colored(
            "-keep  \n",
            &Options {
                context: None,
                show_whitespace: false,
            },
        );
        assert!(result.contains("\x1b[43;30m  \x1b[0m"), "{result:?}");
    }

    #[test]
    fn colored_stray_tab_is_highlighted_yellow() {
        let result = render_colored(
            "-a\tb\n",
            &Options {
                context: None,
                show_whitespace: false,
            },
        );
        assert!(
            result.contains(&format!("\x1b[43;30m{STRAY_TAB_MARKER}\x1b[0m")),
            "{result:?}"
        );
    }

    #[test]
    fn colored_output_marks_omitted_context_in_cyan() {
        let long_text = "a".repeat(20);
        let result = render_colored(
            &format!("-{long_text}X\n+{long_text}Y\n"),
            &Options {
                context: Some(5),
                show_whitespace: false,
            },
        );
        assert!(result.contains("\x1b[36m…\x1b[0m"), "{result:?}");
    }

    #[test]
    fn plain_rendering_never_emits_escape_codes() {
        let result = with_color_override(true, || {
            render(
                "-a b\n+a  b\n",
                &Options {
                    context: None,
                    show_whitespace: true,
                },
                false,
            )
        });
        assert!(!result.contains('\x1b'), "{result:?}");
    }

    #[test]
    fn honors_a_custom_context_size() {
        let result = trim_context(
            "-aaaaaaaaaaaaaaaaaaaaXbbbbbbbbbbbbbbbbbbbb\n+aaaaaaaaaaaaaaaaaaaaYbbbbbbbbbbbbbbbbbbbb\n",
            5,
        );
        assert_eq!(result, "-…aaaaaXbbbbb…\n+…aaaaaYbbbbb…\n");
    }

    #[test]
    fn a_larger_context_keeps_more_text() {
        let result = trim_context(
            "-aaaaaaaaaaaaaaaaaaaaXbbbbbbbbbbbbbbbbbbbb\n+aaaaaaaaaaaaaaaaaaaaYbbbbbbbbbbbbbbbbbbbb\n",
            18,
        );
        assert_eq!(
            result,
            "-…aaaaaaaaaaaaaaaaaaXbbbbbbbbbbbbbbbbbb…\n+…aaaaaaaaaaaaaaaaaaYbbbbbbbbbbbbbbbbbb…\n"
        );
    }

    #[test]
    fn omits_long_shared_context_on_both_sides() {
        let result = focus(
            "-aaaaaaaaaaaaaaaaaaaaXbbbbbbbbbbbbbbbbbbbb\n+aaaaaaaaaaaaaaaaaaaaYbbbbbbbbbbbbbbbbbbbb\n",
        );
        assert_eq!(
            result,
            "-…aaaaaaaaaaaaaaaXbbbbbbbbbbbbbbb…\n+…aaaaaaaaaaaaaaaYbbbbbbbbbbbbbbb…\n"
        );
    }

    #[test]
    fn keeps_short_context_untouched() {
        let result = focus("-one two three\n+one 2   three\n");
        assert_eq!(result, "-one two three\n+one 2   three\n");
    }

    #[test]
    fn keeps_exactly_fifteen_characters_without_ellipsis() {
        let result = focus("-aaaaaaaaaaaaaaaXbbbbbbbbbbbbbbb\n+aaaaaaaaaaaaaaaYbbbbbbbbbbbbbbb\n");
        assert_eq!(
            result,
            "-aaaaaaaaaaaaaaaXbbbbbbbbbbbbbbb\n+aaaaaaaaaaaaaaaYbbbbbbbbbbbbbbb\n"
        );
    }

    #[test]
    fn omits_only_the_side_that_is_long() {
        let result = focus("-aaaaaaaaaaaaaaaaaaaaXb\n+aaaaaaaaaaaaaaaaaaaaYb\n");
        assert_eq!(result, "-…aaaaaaaaaaaaaaaXb\n+…aaaaaaaaaaaaaaaYb\n");
        let result = focus("-aXbbbbbbbbbbbbbbbbbbbb\n+aYbbbbbbbbbbbbbbbbbbbb\n");
        assert_eq!(result, "-aXbbbbbbbbbbbbbbb…\n+aYbbbbbbbbbbbbbbb…\n");
    }

    #[test]
    fn handles_insertion_where_suffix_could_overlap_prefix() {
        let result = focus("-aaaaaaaaaaaaaaaaaaaa\n+aaaaaaaaaaaaaaaaaaaaa\n");
        assert_eq!(result, "-…aaaaaaaaaaaaaaa\n+…aaaaaaaaaaaaaaaa\n");
    }

    #[test]
    fn leaves_headers_hunks_and_unpaired_lines_alone() {
        let input = "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-only removed\n-aaaaaaaaaaaaaaaaaaaaXbbbbbbbbbbbbbbbbbbbb\n+aaaaaaaaaaaaaaaaaaaaYbbbbbbbbbbbbbbbbbbbb\n+only added\n";
        let result = focus(input);
        assert_eq!(
            result,
            "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-only removed\n-…aaaaaaaaaaaaaaaXbbbbbbbbbbbbbbb…\n+…aaaaaaaaaaaaaaaYbbbbbbbbbbbbbbb…\n+only added\n"
        );
    }

    #[test]
    fn focuses_the_aligned_keywords_example() {
        let before = "keywords: Engineering Management, Cross-functional Project Management, E-commerce, Health Tech, HIPAA, Rust, Ruby, Ruby on Rails, TypeScript, JavaScript, Node.js, React, GraphQL, Python, C#, F#, Java, PHP, PostgreSQL, MySQL, SQL Server, AWS, Terraform, Datadog, ";
        let after = " SFTP, Claude Code, MCP, GCP, Docker, Linux, Git, REST, Bash, Shopify, NetSuite, SuiteScript, Salesforce, Stripe";
        let input = format!("-{before}bservability, {after}\n+{before}Observability,{after}\n");
        let result = focus(&input);
        assert_eq!(
            result,
            "-…form, Datadog, bservability,  SFTP, Claude C…\n+…form, Datadog, Observability, SFTP, Claude C…\n"
        );
    }

    #[test]
    fn handles_multibyte_characters() {
        let fifteen = "é".repeat(15);
        let twenty = "é".repeat(20);
        let input = format!("-{twenty}X{twenty}\n+{twenty}Y{twenty}\n");
        let result = focus(&input);
        assert_eq!(
            result,
            format!("-…{fifteen}X{fifteen}…\n+…{fifteen}Y{fifteen}…\n")
        );
    }

    #[test]
    fn preserves_empty_output() {
        assert_eq!(focus(""), "");
    }
}
