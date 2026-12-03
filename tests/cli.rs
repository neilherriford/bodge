use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_bodge")
}

struct Sandbox {
    directory: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let directory =
            std::env::temp_dir().join(format!("bodge-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        Sandbox { directory }
    }

    fn file(&self, name: &str, contents: &str) -> PathBuf {
        let file_path = self.directory.join(name);
        fs::write(&file_path, contents).unwrap();
        file_path
    }

    fn fake_pbcopy(&self) -> PathBuf {
        let fake_bin_directory = self.directory.join("fakebin");
        fs::create_dir_all(&fake_bin_directory).unwrap();
        let script_path = fake_bin_directory.join("pbcopy");
        let captured_path = self.directory.join("clipboard.txt");
        fs::write(
            &script_path,
            format!("#!/bin/sh\n/bin/cat > '{}'\n", captured_path.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fake_bin_directory
    }

    fn clipboard(&self) -> Option<String> {
        fs::read_to_string(self.directory.join("clipboard.txt")).ok()
    }

    fn empty_bin_directory(&self) -> PathBuf {
        let empty_directory = self.directory.join("emptybin");
        fs::create_dir_all(&empty_directory).unwrap();
        empty_directory
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn run(arguments: &[&Path], path_directory: &Path) -> Output {
    Command::new(bin())
        .args(arguments)
        .env("PATH", path_directory)
        .output()
        .unwrap()
}

fn run_str(arguments: &[&str], path_directory: &Path) -> Output {
    Command::new(bin())
        .args(arguments)
        .env("PATH", path_directory)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const PATCH: &str = "--- a/f.md\n+++ b/f.md\n@@ -1,2 +1,2 @@\n the same line\n-It was the best of times, it was the worst of times\n+It was the most tubular of times, it was the most bogus of times\n";

#[test]
fn compares_two_files() {
    let sandbox = Sandbox::new("two");
    let old_file = sandbox.file("a.txt", "one two three\n");
    let new_file = sandbox.file("b.txt", "one 2 three\n");
    let output = run(
        &[&old_file, &new_file, Path::new("--display-only")],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "-one two three\n+one 2   three\n");
}

#[test]
fn identical_files_print_nothing() {
    let sandbox = Sandbox::new("same");
    let old_file = sandbox.file("a.txt", "same\n");
    let new_file = sandbox.file("b.txt", "same\n");
    let output = run(
        &[&old_file, &new_file, Path::new("--display-only")],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success());
    assert_eq!(stdout(&output), "");
}

#[test]
fn converts_a_patch_file() {
    let sandbox = Sandbox::new("patch");
    let patch_file = sandbox.file("x.patch", PATCH);
    let output = run(
        &[&patch_file, Path::new("--display-only")],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.starts_with("--- a/f.md\n+++ b/f.md\n@@ -1,2 +1,2 @@\n"),
        "{text}"
    );
    assert!(!text.contains("the same line"), "{text}");
    let removed_line = text
        .lines()
        .find(|line| line.starts_with("-It was"))
        .expect("removed_line line");
    let added_line = text
        .lines()
        .find(|line| line.starts_with("+It was"))
        .expect("added_line line");
    assert_eq!(
        &added_line[1..],
        "It was the most tubular of times, it was the most bogus of times"
    );
    assert_eq!(
        removed_line
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        "-It was the best of times, it was the worst of times"
    );
    assert_eq!(
        removed_line.find("of times,"),
        added_line.find("of times,"),
        "{text}"
    );
}

#[test]
fn reads_a_patch_from_stdin() {
    let sandbox = Sandbox::new("stdin");
    let mut process = Command::new(bin())
        .args(["-", "--display-only"])
        .env("PATH", sandbox.empty_bin_directory())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process
        .stdin
        .take()
        .unwrap()
        .write_all(PATCH.as_bytes())
        .unwrap();
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("+It was the most tubular"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn copies_output_to_the_clipboard_by_default() {
    let sandbox = Sandbox::new("copy");
    let patch_file = sandbox.file("x.patch", PATCH);
    let output = run(&[&patch_file], &sandbox.fake_pbcopy());
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("copied to clipboard"),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        sandbox.clipboard().as_deref(),
        Some(stdout(&output).as_str())
    );
}

#[test]
fn display_only_leaves_the_clipboard_alone() {
    let sandbox = Sandbox::new("noclip");
    let patch_file = sandbox.file("x.patch", PATCH);
    let output = run(
        &[&patch_file, Path::new("--display-only")],
        &sandbox.fake_pbcopy(),
    );
    assert!(output.status.success());
    assert!(!stdout(&output).is_empty());
    assert_eq!(sandbox.clipboard(), None);
    assert!(!stderr(&output).contains("copied"), "{}", stderr(&output));
}

#[test]
fn empty_output_does_not_overwrite_the_clipboard() {
    let sandbox = Sandbox::new("emptyclip");
    let old_file = sandbox.file("a.txt", "same\n");
    let new_file = sandbox.file("b.txt", "same\n");
    let output = run(&[&old_file, &new_file], &sandbox.fake_pbcopy());
    assert!(output.status.success());
    assert_eq!(sandbox.clipboard(), None);
}

#[test]
fn missing_pbcopy_still_prints_and_succeeds() {
    let sandbox = Sandbox::new("nopbcopy");
    let patch_file = sandbox.file("x.patch", PATCH);
    let output = run(&[&patch_file], &sandbox.empty_bin_directory());
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!stdout(&output).is_empty());
    assert!(
        stderr(&output).contains("pbcopy unavailable"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn help_describes_the_flag_and_exits_zero() {
    let sandbox = Sandbox::new("help");
    for help_flag in ["--help", "-h"] {
        let output = run_str(&[help_flag], &sandbox.empty_bin_directory());
        assert!(output.status.success());
        let text = stdout(&output);
        assert!(text.contains("--display-only"), "{text}");
        assert!(text.contains("Usage:"), "{text}");
    }
}

#[test]
fn version_flag_prints_the_version() {
    let sandbox = Sandbox::new("version");
    let output = run_str(&["--version"], &sandbox.empty_bin_directory());
    assert!(output.status.success());
    assert!(
        stdout(&output).contains(env!("CARGO_PKG_VERSION")),
        "{}",
        stdout(&output)
    );
}

#[test]
fn no_arguments_is_a_usage_error() {
    let sandbox = Sandbox::new("noargs");
    let output = run_str(&[], &sandbox.empty_bin_directory());
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Usage:"), "{}", stderr(&output));
}

#[test]
fn three_files_is_a_usage_error() {
    let sandbox = Sandbox::new("three");
    let output = run_str(&["a", "b", "c"], &sandbox.empty_bin_directory());
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn unknown_flag_is_a_usage_error() {
    let sandbox = Sandbox::new("unknown");
    let output = run_str(&["--nope", "a"], &sandbox.empty_bin_directory());
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--nope"), "{}", stderr(&output));
}

#[test]
fn missing_file_reports_the_path_and_fails() {
    let sandbox = Sandbox::new("missing");
    let output = run_str(
        &["/definitely/not/here.patch", "--display-only"],
        &sandbox.empty_bin_directory(),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("/definitely/not/here.patch"),
        "{}",
        stderr(&output)
    );
    assert_eq!(stdout(&output), "");
}

#[test]
fn utf8_text_aligns_by_characters() {
    let sandbox = Sandbox::new("utf8");
    let old_file = sandbox.file("a.txt", "a café b\n");
    let new_file = sandbox.file("b.txt", "a cafe b\n");
    let output = run(
        &[&old_file, &new_file, Path::new("--display-only")],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success());
    assert_eq!(stdout(&output), "-a café b\n+a cafe b\n");
}

#[test]
fn forced_color_colors_output_and_plain_flag_disables_it() {
    let sandbox = Sandbox::new("color");
    let patch_file = sandbox.file("x.patch", PATCH);
    let colored_output = Command::new(bin())
        .arg(&patch_file)
        .arg("--display-only")
        .env("CLICOLOR_FORCE", "1")
        .env("PATH", sandbox.empty_bin_directory())
        .output()
        .unwrap();
    let plain_output = Command::new(bin())
        .arg(&patch_file)
        .args(["--display-only", "--plain"])
        .env("CLICOLOR_FORCE", "1")
        .env("PATH", sandbox.empty_bin_directory())
        .output()
        .unwrap();
    assert!(stdout(&colored_output).contains("\x1b["));
    assert!(!stdout(&plain_output).contains("\x1b["));
}

#[test]
fn context_flag_omits_long_unchanged_context() {
    let sandbox = Sandbox::new("context");
    let old_file = sandbox.file("a.txt", "aaaaaaaaaaaaaaaaaaaa old bbbbbbbbbbbbbbbbbbbb\n");
    let new_file = sandbox.file("b.txt", "aaaaaaaaaaaaaaaaaaaa new bbbbbbbbbbbbbbbbbbbb\n");
    let default_context = run(
        &[
            &old_file,
            &new_file,
            Path::new("--display-only"),
            Path::new("--context"),
        ],
        &sandbox.empty_bin_directory(),
    );
    assert!(
        default_context.status.success(),
        "{}",
        stderr(&default_context)
    );
    assert_eq!(
        stdout(&default_context),
        "-…aaaaaaaaaaaaaa old bbbbbbbbbbbbbb…\n+…aaaaaaaaaaaaaa new bbbbbbbbbbbbbb…\n"
    );
    let custom_context = run(
        &[
            &old_file,
            &new_file,
            Path::new("--display-only"),
            Path::new("--context=5"),
        ],
        &sandbox.empty_bin_directory(),
    );
    assert_eq!(
        stdout(&custom_context),
        "-…aaaa old bbbb…\n+…aaaa new bbbb…\n"
    );
    let without_flag = run(
        &[&old_file, &new_file, Path::new("--display-only")],
        &sandbox.empty_bin_directory(),
    );
    assert!(!stdout(&without_flag).contains('…'));
}

#[test]
fn context_flag_below_minimum_is_a_usage_error() {
    let sandbox = Sandbox::new("context-minimum");
    let output = run_str(&["--context=4", "a"], &sandbox.empty_bin_directory());
    assert!(!output.status.success());
}

#[test]
fn show_whitespace_flag_marks_changed_whitespace() {
    let sandbox = Sandbox::new("show-whitespace");
    let old_file = sandbox.file("a.txt", "day, and x\n");
    let new_file = sandbox.file("b.txt", "day  and x\n");
    let output = run(
        &[
            &old_file,
            &new_file,
            Path::new("--display-only"),
            Path::new("--show-whitespace"),
        ],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "-day, and x\n+day· and x\n");
}

const APPLY_PATCH: &str = "--- a/f.md\n+++ b/f.md\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";

#[test]
fn apply_modifies_a_file() {
    let sandbox = Sandbox::new("apply");
    sandbox.file("f.md", "one\ntwo\nthree\n");
    let patch_file = sandbox.file("x.patch", APPLY_PATCH);
    let output = run(
        &[
            Path::new("apply"),
            Path::new("-C"),
            &sandbox.directory,
            &patch_file,
        ],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "patched f.md\n");
    assert_eq!(
        fs::read_to_string(sandbox.directory.join("f.md")).unwrap(),
        "one\nTWO\nthree\n"
    );
}

#[test]
fn apply_check_leaves_files_alone() {
    let sandbox = Sandbox::new("apply-check");
    sandbox.file("f.md", "one\ntwo\nthree\n");
    let patch_file = sandbox.file("x.patch", APPLY_PATCH);
    let output = run(
        &[
            Path::new("apply"),
            Path::new("--check"),
            Path::new("-C"),
            &sandbox.directory,
            &patch_file,
        ],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "would patch f.md\n");
    assert_eq!(
        fs::read_to_string(sandbox.directory.join("f.md")).unwrap(),
        "one\ntwo\nthree\n"
    );
}

#[test]
fn apply_reverse_undoes_a_patch() {
    let sandbox = Sandbox::new("apply-reverse");
    sandbox.file("f.md", "one\nTWO\nthree\n");
    let patch_file = sandbox.file("x.patch", APPLY_PATCH);
    let output = run(
        &[
            Path::new("apply"),
            Path::new("-R"),
            Path::new("-C"),
            &sandbox.directory,
            &patch_file,
        ],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(sandbox.directory.join("f.md")).unwrap(),
        "one\ntwo\nthree\n"
    );
}

#[test]
fn apply_creates_a_missing_file() {
    let sandbox = Sandbox::new("apply-create");
    let patch_file = sandbox.file(
        "x.patch",
        "--- /dev/null\n+++ b/new.md\n@@ -0,0 +1 @@\n+hello\n",
    );
    let output = run(
        &[
            Path::new("apply"),
            Path::new("-C"),
            &sandbox.directory,
            &patch_file,
        ],
        &sandbox.empty_bin_directory(),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(sandbox.directory.join("new.md")).unwrap(),
        "hello\n"
    );
}

#[test]
fn apply_failure_exits_nonzero_and_changes_nothing() {
    let sandbox = Sandbox::new("apply-fail");
    sandbox.file("f.md", "nothing\nlike\nit\n");
    let patch_file = sandbox.file("x.patch", APPLY_PATCH);
    let output = run(
        &[
            Path::new("apply"),
            Path::new("-C"),
            &sandbox.directory,
            &patch_file,
        ],
        &sandbox.empty_bin_directory(),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("f.md"), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(sandbox.directory.join("f.md")).unwrap(),
        "nothing\nlike\nit\n"
    );
}

#[test]
fn apply_reads_a_patch_from_stdin() {
    let sandbox = Sandbox::new("apply-stdin");
    sandbox.file("f.md", "one\ntwo\nthree\n");
    let mut child = Command::new(bin())
        .args(["apply", "-C"])
        .arg(&sandbox.directory)
        .arg("-")
        .env("PATH", sandbox.empty_bin_directory())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(APPLY_PATCH.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        fs::read_to_string(sandbox.directory.join("f.md")).unwrap(),
        "one\nTWO\nthree\n"
    );
}

#[test]
fn view_subcommand_matches_the_default_behavior() {
    let sandbox = Sandbox::new("view-sub");
    let patch_file = sandbox.file("x.patch", PATCH);
    let implicit = run(
        &[
            &patch_file,
            Path::new("--display-only"),
            Path::new("--plain"),
        ],
        &sandbox.empty_bin_directory(),
    );
    let explicit = run(
        &[
            Path::new("view"),
            &patch_file,
            Path::new("--display-only"),
            Path::new("--plain"),
        ],
        &sandbox.empty_bin_directory(),
    );
    assert!(explicit.status.success(), "{}", stderr(&explicit));
    assert_eq!(stdout(&explicit), stdout(&implicit));
}

#[test]
fn help_lists_the_subcommands() {
    let sandbox = Sandbox::new("help-sub");
    let output = run_str(&["--help"], &sandbox.empty_bin_directory());
    let text = stdout(&output);
    assert!(text.contains("view"), "{text}");
    assert!(text.contains("apply"), "{text}");
}
