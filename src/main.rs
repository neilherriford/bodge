mod align;
mod apply;
mod diff;
mod patch;
mod render;

use clap::{Args, Parser, Subcommand};
use std::io::{IsTerminal, Read, Write};
use std::process::{Command, Stdio};

#[derive(Parser)]
#[command(
    name = "bodge",
    version,
    about = "Convert a patch for plain text prose to something more human readable.",
    long_about = "Convert a patch for plain text prose to something more human readable.
Work alongside a robot editor to improve plaintext prose.  Have it
communicate suggestions via git patch, then use this tool to make it
a little more visible and clear what changes are being recommended.
Groups like lines, and word changes spaced out so that the differences
are clear.

With no subcommand, bodge behaves as `bodge view`.",
    override_usage = "bodge [OPTIONS] <PATCH|->\n       bodge [OPTIONS] <OLD> <NEW>\n       bodge view [OPTIONS] <PATCH|->\n       bodge apply [OPTIONS] <PATCH|->",
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Subcommands>,

    #[command(flatten)]
    view: ViewArguments,
}

#[derive(Subcommand)]
enum Subcommands {
    #[command(about = "Show a patch, or the difference between two files, word-aligned")]
    View(ViewArguments),

    #[command(about = "Apply a patch to files, creating files that do not exist")]
    Apply(apply::ApplyArguments),
}

#[derive(Args, Clone)]
struct ViewArguments {
    #[arg(long, help = "Print only; do not copy the output to the clipboard")]
    display_only: bool,

    #[arg(long, help = "Do not colorize the output")]
    plain: bool,

    #[arg(
        long,
        value_name = "CHARACTERS",
        num_args = 0..=1,
        value_parser = clap::value_parser!(u64).range(render::MINIMUM_CONTEXT_CHARACTERS..),
        help = "Omit unchanged text farther than CHARACTERS (min 5, default 15) from each change"
    )]
    context: Option<Option<u64>>,

    #[arg(long, help = "Show spaces as · and tabs as → inside changed text")]
    show_whitespace: bool,

    #[arg(
        value_name = "FILE",
        num_args = 1..=2,
        required = true,
        help = "A patch (or - for stdin), or an old and a new file to compare"
    )]
    files: Vec<String>,
}

fn read_input(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut contents = String::new();
        std::io::stdin()
            .read_to_string(&mut contents)
            .map_err(|error| format!("stdin: {error}"))?;
        Ok(contents)
    } else {
        std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))
    }
}

fn compare(old_text: &str, new_text: &str) -> String {
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let mut result = String::new();

    for block in diff::change_blocks(&old_lines, &new_lines) {
        align::emit(
            &old_lines[block.old_start..block.old_end],
            &new_lines[block.new_start..block.new_end],
            &mut result,
        );
    }
    result
}

fn wants_color(plain: bool, is_terminal: bool, color_forced: bool) -> bool {
    !plain && (is_terminal || color_forced)
}

fn copy_to_clipboard(text: &str) -> std::io::Result<()> {
    let mut child = Command::new("pbcopy").stdin(Stdio::piped()).spawn()?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(text.as_bytes())?;

    if child.wait()?.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("pbcopy failed"))
    }
}

fn view(arguments: ViewArguments) -> Result<(), String> {
    let output = match arguments.files.as_slice() {
        [patch_file] => patch::convert(&read_input(patch_file)?),
        [old_file, new_file] => compare(&read_input(old_file)?, &read_input(new_file)?),
        _ => unreachable!("clap enforces one or two files"),
    };

    let options = render::Options {
        context: arguments
            .context
            .map(|requested| requested.unwrap_or(render::DEFAULT_CONTEXT_CHARACTERS)),
        show_whitespace: arguments.show_whitespace,
    };
    let color_forced = std::env::var_os("CLICOLOR_FORCE").is_some_and(|value| value != "0");
    let wants_color = wants_color(
        arguments.plain,
        std::io::stdout().is_terminal(),
        color_forced,
    );
    let use_color = wants_color && colored::control::SHOULD_COLORIZE.should_colorize();
    print!("{}", render::render(&output, &options, use_color));

    if !arguments.display_only && !output.is_empty() {
        match copy_to_clipboard(&render::render(&output, &options, false)) {
            Ok(()) => eprintln!("(copied to clipboard)"),
            Err(_) => eprintln!("(pbcopy unavailable; not copied)"),
        }
    }

    Ok(())
}

fn apply_patch(arguments: apply::ApplyArguments) -> Result<(), String> {
    let patch_text = read_input(&arguments.patch)?;
    for line in apply::execute(&patch_text, &arguments)? {
        println!("{line}");
    }
    Ok(())
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Some(Subcommands::View(arguments)) => view(arguments),
        Some(Subcommands::Apply(arguments)) => apply_patch(arguments),
        None => view(cli.view),
    }
}

fn main() {
    if let Err(message) = run(Cli::parse()) {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse_view<const N: usize>(arguments: [&str; N]) -> Result<ViewArguments, clap::Error> {
        let cli = Cli::try_parse_from(arguments)?;
        match cli.command {
            Some(Subcommands::View(view_arguments)) => Ok(view_arguments),
            Some(Subcommands::Apply(_)) => panic!("expected a view invocation"),
            None => Ok(cli.view),
        }
    }

    fn parse_apply<const N: usize>(
        arguments: [&str; N],
    ) -> Result<apply::ApplyArguments, clap::Error> {
        match Cli::try_parse_from(arguments)?.command {
            Some(Subcommands::Apply(apply_arguments)) => Ok(apply_arguments),
            _ => panic!("expected an apply invocation"),
        }
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_one_file() {
        let cli = parse_view(["bodge", "a.patch"]).unwrap();
        assert_eq!(cli.files, vec!["a.patch"]);
        assert!(!cli.display_only);
    }

    #[test]
    fn plain_flag_defaults_to_off_and_can_go_anywhere() {
        assert!(!parse_view(["bodge", "a"]).unwrap().plain);
        assert!(parse_view(["bodge", "--plain", "a"]).unwrap().plain);
        assert!(parse_view(["bodge", "a", "--plain"]).unwrap().plain);
    }

    #[test]
    fn wants_color_on_terminal_or_when_forced() {
        assert!(wants_color(false, true, false));
        assert!(wants_color(false, false, true));
        assert!(!wants_color(false, false, false));
    }

    #[test]
    fn plain_overrides_terminal_and_forced_color() {
        assert!(!wants_color(true, true, false));
        assert!(!wants_color(true, true, true));
        assert!(!wants_color(true, false, true));
    }

    #[test]
    fn show_whitespace_flag_defaults_to_off_and_can_go_anywhere() {
        assert!(!parse_view(["bodge", "a"]).unwrap().show_whitespace);
        let before = parse_view(["bodge", "--show-whitespace", "a"]).unwrap();
        let after = parse_view(["bodge", "a", "--show-whitespace"]).unwrap();
        assert!(before.show_whitespace && after.show_whitespace);
    }

    #[test]
    fn context_defaults_to_off() {
        assert_eq!(parse_view(["bodge", "a"]).unwrap().context, None);
    }

    #[test]
    fn bare_context_flag_uses_the_default_of_fifteen() {
        let cli = parse_view(["bodge", "a", "--context"]).unwrap();
        assert_eq!(cli.context, Some(None));
        assert_eq!(cli.files, vec!["a"]);
    }

    #[test]
    fn context_flag_takes_a_number() {
        let spaced = parse_view(["bodge", "--context", "20", "a"]).unwrap();
        let joined = parse_view(["bodge", "--context=20", "a"]).unwrap();
        assert_eq!(spaced.context, Some(Some(20)));
        assert_eq!(joined.context, Some(Some(20)));
    }

    #[test]
    fn context_flag_accepts_the_minimum_of_five() {
        let cli = parse_view(["bodge", "--context", "5", "a"]).unwrap();
        assert_eq!(cli.context, Some(Some(5)));
    }

    #[test]
    fn context_flag_rejects_values_below_five() {
        assert!(parse_view(["bodge", "--context", "4", "a"]).is_err());
        assert!(parse_view(["bodge", "--context", "0", "a"]).is_err());
    }

    #[test]
    fn context_flag_rejects_non_numbers() {
        assert!(parse_view(["bodge", "--context=lots", "a"]).is_err());
    }

    #[test]
    fn explicit_view_subcommand_matches_the_default() {
        let explicit = parse_view(["bodge", "view", "--context=20", "a"]).unwrap();
        let implicit = parse_view(["bodge", "--context=20", "a"]).unwrap();
        assert_eq!(explicit.context, implicit.context);
        assert_eq!(explicit.files, implicit.files);
    }

    #[test]
    fn view_subcommand_takes_two_files_and_flags() {
        let view_arguments = parse_view(["bodge", "view", "--plain", "a", "b"]).unwrap();
        assert!(view_arguments.plain);
        assert_eq!(view_arguments.files, vec!["a", "b"]);
    }

    #[test]
    fn view_subcommand_requires_a_file() {
        assert!(parse_view(["bodge", "view"]).is_err());
    }

    #[test]
    fn apply_subcommand_defaults() {
        let apply_arguments = parse_apply(["bodge", "apply", "p.diff"]).unwrap();
        assert_eq!(apply_arguments.patch, "p.diff");
        assert_eq!(apply_arguments.strip, 1);
        assert!(!apply_arguments.check && !apply_arguments.reverse);
        assert!(apply_arguments.directory.is_none());
    }

    #[test]
    fn apply_subcommand_parses_all_options() {
        let apply_arguments = parse_apply([
            "bodge",
            "apply",
            "-p",
            "0",
            "--dry-run",
            "-R",
            "-C",
            "/tmp",
            "p.diff",
        ])
        .unwrap();
        assert_eq!(apply_arguments.strip, 0);
        assert!(apply_arguments.check && apply_arguments.reverse);
        assert_eq!(
            apply_arguments.directory,
            Some(std::path::PathBuf::from("/tmp"))
        );
    }

    #[test]
    fn apply_check_flag_has_a_dry_run_alias() {
        let long = parse_apply(["bodge", "apply", "--check", "p"]).unwrap();
        let alias = parse_apply(["bodge", "apply", "--dry-run", "p"]).unwrap();
        assert!(long.check && alias.check);
    }

    #[test]
    fn apply_requires_a_patch() {
        assert!(Cli::try_parse_from(["bodge", "apply"]).is_err());
    }

    #[test]
    fn apply_rejects_view_flags() {
        assert!(Cli::try_parse_from(["bodge", "apply", "--context", "p"]).is_err());
    }

    #[test]
    fn parses_two_files() {
        let cli = parse_view(["bodge", "a", "b"]).unwrap();
        assert_eq!(cli.files, vec!["a", "b"]);
    }

    #[test]
    fn parses_dash_as_stdin_file() {
        let cli = parse_view(["bodge", "-"]).unwrap();
        assert_eq!(cli.files, vec!["-"]);
    }

    #[test]
    fn display_only_flag_can_go_anywhere() {
        let flag_first = parse_view(["bodge", "--display-only", "a"]).unwrap();
        let flag_last = parse_view(["bodge", "a", "--display-only"]).unwrap();
        assert!(flag_first.display_only && flag_last.display_only);
    }

    #[test]
    fn rejects_no_files() {
        assert!(parse_view(["bodge"]).is_err());
    }

    #[test]
    fn rejects_three_files() {
        assert!(parse_view(["bodge", "a", "b", "c"]).is_err());
    }

    #[test]
    fn rejects_unknown_flag() {
        assert!(parse_view(["bodge", "--nope", "a"]).is_err());
    }

    #[test]
    fn compare_identical_texts_is_empty() {
        assert_eq!(compare("a b c\n", "a b c\n"), "");
    }

    #[test]
    fn compare_shows_changed_line_pair() {
        assert_eq!(compare("a b c\n", "a X c\n"), "-a b c\n+a X c\n");
    }

    #[test]
    fn compare_shows_added_and_removed_lines() {
        assert_eq!(compare("keep\n", "keep\nnew line\n"), "+new line\n");
        assert_eq!(compare("keep\nold line\n", "keep\n"), "-old line\n");
    }

    #[test]
    fn compare_pairs_edits_around_an_insertion() {
        let old_text = "alpha beta gamma delta epsilon\nzeta eta theta iota kappa\n";
        let new_text = "a completely new unrelated line\nalpha beta GAMMA delta epsilon\nzeta eta theta iota KAPPA\n";
        let output = compare(old_text, new_text);
        assert!(output.contains("+a completely new unrelated line\n-alpha beta gamma delta epsilon\n+alpha beta GAMMA delta epsilon\n"), "{output}");
    }

    #[test]
    fn read_input_reports_missing_files() {
        let message = read_input("/definitely/not/here").unwrap_err();
        assert!(message.contains("/definitely/not/here"), "{message}");
    }
}
