use clap::Args;
use diffy::patch_set::{FileOperation, ParseOptions, PatchKind, PatchSet};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

#[derive(Args, Clone, Debug)]
pub struct ApplyArguments {
    #[arg(value_name = "PATCH", help = "A patch file (or - for stdin)")]
    pub patch: String,

    #[arg(
        short = 'p',
        long,
        value_name = "N",
        default_value_t = 1,
        help = "Strip N leading path components from file names in the patch"
    )]
    pub strip: usize,

    #[arg(
        long,
        visible_alias = "dry-run",
        help = "Report what would change without writing anything"
    )]
    pub check: bool,

    #[arg(short = 'R', long, help = "Apply the patch in reverse")]
    pub reverse: bool,

    #[arg(
        short = 'C',
        long,
        value_name = "DIR",
        help = "Resolve file names relative to DIR instead of the current directory"
    )]
    pub directory: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
enum Target {
    Create(String),
    Delete(String),
    Modify { original: String, modified: String },
    Rename { from: String, to: String },
    Copy { from: String, to: String },
}

#[derive(Debug, PartialEq)]
enum Step {
    Patched(String),
    Created(String),
    Deleted(String),
    Renamed(String, String),
    Copied(String, String),
}

struct Workspace {
    base: PathBuf,
    pending: BTreeMap<PathBuf, Option<String>>,
}

impl Workspace {
    fn new(base: PathBuf) -> Workspace {
        Workspace {
            base,
            pending: BTreeMap::new(),
        }
    }

    fn exists(&self, path: &Path) -> bool {
        match self.pending.get(path) {
            Some(state) => state.is_some(),
            None => self.base.join(path).is_file(),
        }
    }

    fn read(&self, path: &Path) -> Result<String, String> {
        match self.pending.get(path) {
            Some(Some(contents)) => Ok(contents.clone()),
            Some(None) => Err(format!("{}: no such file", path.display())),
            None => {
                let full_path = self.base.join(path);
                if !full_path.is_file() {
                    return Err(format!("{}: no such file", path.display()));
                }
                std::fs::read_to_string(&full_path)
                    .map_err(|error| format!("{}: {error}", path.display()))
            }
        }
    }

    fn set(&mut self, path: PathBuf, contents: String) {
        self.pending.insert(path, Some(contents));
    }

    fn remove(&mut self, path: PathBuf) {
        self.pending.insert(path, None);
    }
}

fn safe_path(text: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(text);
    let is_unsafe = text.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::Prefix(_)));
    if is_unsafe {
        Err(format!("{text}: unsafe path in patch"))
    } else {
        Ok(path)
    }
}

fn resolve_target(
    operation: &FileOperation<'_, str>,
    strip: usize,
    reverse: bool,
) -> Result<Target, String> {
    let stripped = operation.strip_prefix(strip);
    let target = match stripped {
        FileOperation::Create(path) => Target::Create(path.into_owned()),
        FileOperation::Delete(path) => Target::Delete(path.into_owned()),
        FileOperation::Modify { original, modified } => Target::Modify {
            original: original.into_owned(),
            modified: modified.into_owned(),
        },
        FileOperation::Rename { from, to } => Target::Rename {
            from: from.into_owned(),
            to: to.into_owned(),
        },
        FileOperation::Copy { from, to } => Target::Copy {
            from: from.into_owned(),
            to: to.into_owned(),
        },
    };

    if !reverse {
        return Ok(target);
    }
    match target {
        Target::Create(path) => Ok(Target::Delete(path)),
        Target::Delete(path) => Ok(Target::Create(path)),
        Target::Modify { original, modified } => Ok(Target::Modify {
            original: modified,
            modified: original,
        }),
        Target::Rename { from, to } => Ok(Target::Rename { from: to, to: from }),
        Target::Copy { to, .. } => Err(format!("{to}: reversing a copy is not supported")),
    }
}

fn apply_text(
    base_text: &str,
    patch: &diffy::Patch<'_, str>,
    label: &str,
) -> Result<String, String> {
    diffy::apply(base_text, patch).map_err(|error| format!("{label}: {error}"))
}

fn plan_target(
    target: Target,
    patch: &diffy::Patch<'_, str>,
    workspace: &mut Workspace,
) -> Result<Step, String> {
    match target {
        Target::Create(text) => {
            let path = safe_path(&text)?;
            if workspace.exists(&path) {
                return Err(format!("{text}: already exists"));
            }
            let contents = apply_text("", patch, &text)?;
            workspace.set(path, contents);
            Ok(Step::Created(text))
        }
        Target::Delete(text) => {
            let path = safe_path(&text)?;
            let remaining = apply_text(&workspace.read(&path)?, patch, &text)?;
            if !remaining.is_empty() {
                return Err(format!("{text}: not empty after applying deletion patch"));
            }
            workspace.remove(path);
            Ok(Step::Deleted(text))
        }
        Target::Modify { original, modified } => {
            let original_path = safe_path(&original)?;
            let modified_path = safe_path(&modified)?;
            let (text, path) = if original == modified || workspace.exists(&original_path) {
                (original, original_path)
            } else {
                (modified, modified_path)
            };
            let contents = apply_text(&workspace.read(&path)?, patch, &text)?;
            workspace.set(path, contents);
            Ok(Step::Patched(text))
        }
        Target::Rename { from, to } => {
            let from_path = safe_path(&from)?;
            let to_path = safe_path(&to)?;
            if workspace.exists(&to_path) {
                return Err(format!("{to}: already exists"));
            }
            let contents = apply_text(&workspace.read(&from_path)?, patch, &from)?;
            workspace.remove(from_path);
            workspace.set(to_path, contents);
            Ok(Step::Renamed(from, to))
        }
        Target::Copy { from, to } => {
            let from_path = safe_path(&from)?;
            let to_path = safe_path(&to)?;
            if workspace.exists(&to_path) {
                return Err(format!("{to}: already exists"));
            }
            let contents = apply_text(&workspace.read(&from_path)?, patch, &from)?;
            workspace.set(to_path, contents);
            Ok(Step::Copied(from, to))
        }
    }
}

fn plan(
    patch_text: &str,
    arguments: &ApplyArguments,
    workspace: &mut Workspace,
) -> Result<Vec<Step>, Vec<String>> {
    if patch_text.trim().is_empty() {
        return Err(vec!["no patches found".to_string()]);
    }

    let mut steps = Vec::new();
    let mut failures = Vec::new();
    let mut found_any = false;

    let options = if patch_text
        .lines()
        .any(|line| line.starts_with("diff --git "))
    {
        ParseOptions::gitdiff()
    } else {
        ParseOptions::unidiff()
    };

    for parsed in PatchSet::parse(patch_text, options) {
        found_any = true;
        let file_patch = match parsed {
            Ok(file_patch) => file_patch,
            Err(error) => {
                failures.push(error.to_string());
                break;
            }
        };
        let text_patch = match file_patch.patch() {
            PatchKind::Text(text_patch) => text_patch,
            PatchKind::Binary(_) => {
                failures.push("binary patches are not supported".to_string());
                continue;
            }
        };
        let target =
            match resolve_target(file_patch.operation(), arguments.strip, arguments.reverse) {
                Ok(target) => target,
                Err(message) => {
                    failures.push(message);
                    continue;
                }
            };

        let reversed;
        let patch_to_apply = if arguments.reverse {
            reversed = text_patch.reverse();
            &reversed
        } else {
            text_patch
        };
        match plan_target(target, patch_to_apply, workspace) {
            Ok(step) => steps.push(step),
            Err(message) => failures.push(message),
        }
    }

    if !found_any {
        failures.push("no patches found".to_string());
    }
    if failures.is_empty() {
        Ok(steps)
    } else {
        Err(failures)
    }
}

fn atomic_write(path: &Path, contents: &str) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", path.display()))?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary_path = parent.join(format!(".{file_name}.bodge-{}.tmp", std::process::id()));

    let write_result = std::fs::write(&temporary_path, contents)
        .and_then(|_| match std::fs::metadata(path) {
            Ok(metadata) => std::fs::set_permissions(&temporary_path, metadata.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|_| std::fs::rename(&temporary_path, path));

    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temporary_path);
        return Err(format!("{}: {error}", path.display()));
    }
    Ok(())
}

fn commit(workspace: &Workspace) -> Result<(), String> {
    for (path, state) in &workspace.pending {
        if let Some(contents) = state {
            atomic_write(&workspace.base.join(path), contents)?;
        }
    }
    for (path, state) in &workspace.pending {
        if state.is_none() {
            let full_path = workspace.base.join(path);
            if full_path.exists() {
                std::fs::remove_file(&full_path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
            }
        }
    }
    Ok(())
}

fn describe(step: &Step, check: bool) -> String {
    let (past, future, subject) = match step {
        Step::Patched(path) => ("patched", "patch", path.clone()),
        Step::Created(path) => ("created", "create", path.clone()),
        Step::Deleted(path) => ("deleted", "delete", path.clone()),
        Step::Renamed(from, to) => ("renamed", "rename", format!("{from} -> {to}")),
        Step::Copied(from, to) => ("copied", "copy", format!("{from} -> {to}")),
    };
    if check {
        format!("would {future} {subject}")
    } else {
        format!("{past} {subject}")
    }
}

pub fn execute(patch_text: &str, arguments: &ApplyArguments) -> Result<Vec<String>, String> {
    let base = arguments
        .directory
        .clone()
        .unwrap_or_else(|| PathBuf::from("."));
    let mut workspace = Workspace::new(base);

    let steps =
        plan(patch_text, arguments, &mut workspace).map_err(|failures| failures.join("\n"))?;
    if !arguments.check {
        commit(&workspace)?;
    }
    let result = steps
        .iter()
        .map(|step| describe(step, arguments.check))
        .collect();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIRECTORY_COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TemporaryDirectory {
        path: PathBuf,
    }

    impl TemporaryDirectory {
        fn new() -> TemporaryDirectory {
            let number = DIRECTORY_COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir()
                .join(format!("bodge-apply-test-{}-{number}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TemporaryDirectory { path }
        }

        fn write(&self, name: &str, contents: &str) {
            let full_path = self.path.join(name);
            std::fs::create_dir_all(full_path.parent().unwrap()).unwrap();
            std::fs::write(full_path, contents).unwrap();
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.path.join(name)).unwrap()
        }

        fn exists(&self, name: &str) -> bool {
            self.path.join(name).exists()
        }

        fn arguments(&self) -> ApplyArguments {
            ApplyArguments {
                patch: String::new(),
                strip: 1,
                check: false,
                reverse: false,
                directory: Some(self.path.clone()),
            }
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    const MODIFY_PATCH: &str =
        "--- a/f.md\n+++ b/f.md\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";

    #[test]
    fn applies_a_modification() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "one\ntwo\nthree\n");
        let report = execute(MODIFY_PATCH, &directory.arguments()).unwrap();
        assert_eq!(directory.read("f.md"), "one\nTWO\nthree\n");
        assert_eq!(report, vec!["patched f.md"]);
    }

    #[test]
    fn check_reports_without_writing() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "one\ntwo\nthree\n");
        let mut arguments = directory.arguments();
        arguments.check = true;
        let report = execute(MODIFY_PATCH, &arguments).unwrap();
        assert_eq!(directory.read("f.md"), "one\ntwo\nthree\n");
        assert_eq!(report, vec!["would patch f.md"]);
    }

    #[test]
    fn reverse_undoes_a_patch() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "one\nTWO\nthree\n");
        let mut arguments = directory.arguments();
        arguments.reverse = true;
        execute(MODIFY_PATCH, &arguments).unwrap();
        assert_eq!(directory.read("f.md"), "one\ntwo\nthree\n");
    }

    #[test]
    fn mismatched_hunk_fails_and_writes_nothing() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "completely\ndifferent\ntext\n");
        let message = execute(MODIFY_PATCH, &directory.arguments()).unwrap_err();
        assert!(message.contains("f.md"), "{message}");
        assert!(message.contains("hunk #1"), "{message}");
        assert_eq!(directory.read("f.md"), "completely\ndifferent\ntext\n");
    }

    #[test]
    fn tolerates_line_number_drift() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "intro\nmore intro\none\ntwo\nthree\n");
        execute(MODIFY_PATCH, &directory.arguments()).unwrap();
        assert_eq!(
            directory.read("f.md"),
            "intro\nmore intro\none\nTWO\nthree\n"
        );
    }

    #[test]
    fn applies_several_hunks() {
        let directory = TemporaryDirectory::new();
        let original: String = (1..=30).map(|number| format!("line {number}\n")).collect();
        directory.write("f.md", &original);
        let patch = "--- a/f.md\n+++ b/f.md\n@@ -2,3 +2,3 @@\n line 2\n-line 3\n+LINE 3\n line 4\n@@ -28,3 +28,3 @@\n line 28\n-line 29\n+LINE 29\n line 30\n";
        execute(patch, &directory.arguments()).unwrap();
        let result = directory.read("f.md");
        assert!(result.contains("LINE 3\n") && result.contains("LINE 29\n"));
        assert!(!result.contains("line 3\n") && !result.contains("line 29\n"));
    }

    #[test]
    fn applies_several_files_atomically_when_one_fails() {
        let directory = TemporaryDirectory::new();
        directory.write("a.md", "one\ntwo\nthree\n");
        directory.write("b.md", "nothing\nmatches\nhere\n");
        let patch = format!(
            "{}{}",
            "--- a/a.md\n+++ b/a.md\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n",
            "--- a/b.md\n+++ b/b.md\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n"
        );
        let message = execute(&patch, &directory.arguments()).unwrap_err();
        assert!(message.contains("b.md"), "{message}");
        assert_eq!(directory.read("a.md"), "one\ntwo\nthree\n");
    }

    #[test]
    fn applies_several_files() {
        let directory = TemporaryDirectory::new();
        directory.write("a.md", "one\ntwo\nthree\n");
        directory.write("b.md", "one\ntwo\nthree\n");
        let patch = format!(
            "{}{}",
            "--- a/a.md\n+++ b/a.md\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n",
            "--- a/b.md\n+++ b/b.md\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n"
        );
        let report = execute(&patch, &directory.arguments()).unwrap();
        assert_eq!(directory.read("a.md"), "one\nTWO\nthree\n");
        assert_eq!(directory.read("b.md"), "one\n2\nthree\n");
        assert_eq!(report, vec!["patched a.md", "patched b.md"]);
    }

    #[test]
    fn creates_a_missing_file_including_directories() {
        let directory = TemporaryDirectory::new();
        let patch = "--- /dev/null\n+++ b/notes/new.md\n@@ -0,0 +1,2 @@\n+first\n+second\n";
        let report = execute(patch, &directory.arguments()).unwrap();
        assert_eq!(directory.read("notes/new.md"), "first\nsecond\n");
        assert_eq!(report, vec!["created notes/new.md"]);
    }

    #[test]
    fn refuses_to_create_a_file_that_exists() {
        let directory = TemporaryDirectory::new();
        directory.write("new.md", "already here\n");
        let patch = "--- /dev/null\n+++ b/new.md\n@@ -0,0 +1 @@\n+first\n";
        let message = execute(patch, &directory.arguments()).unwrap_err();
        assert!(message.contains("already exists"), "{message}");
        assert_eq!(directory.read("new.md"), "already here\n");
    }

    #[test]
    fn check_creation_does_not_create() {
        let directory = TemporaryDirectory::new();
        let mut arguments = directory.arguments();
        arguments.check = true;
        let patch = "--- /dev/null\n+++ b/new.md\n@@ -0,0 +1 @@\n+first\n";
        let report = execute(patch, &arguments).unwrap();
        assert!(!directory.exists("new.md"));
        assert_eq!(report, vec!["would create new.md"]);
    }

    #[test]
    fn reversing_a_creation_deletes_the_file() {
        let directory = TemporaryDirectory::new();
        directory.write("new.md", "first\n");
        let mut arguments = directory.arguments();
        arguments.reverse = true;
        let patch = "--- /dev/null\n+++ b/new.md\n@@ -0,0 +1 @@\n+first\n";
        let report = execute(patch, &arguments).unwrap();
        assert!(!directory.exists("new.md"));
        assert_eq!(report, vec!["deleted new.md"]);
    }

    #[test]
    fn deletes_a_file() {
        let directory = TemporaryDirectory::new();
        directory.write("old.md", "bye\n");
        let patch = "--- a/old.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n";
        let report = execute(patch, &directory.arguments()).unwrap();
        assert!(!directory.exists("old.md"));
        assert_eq!(report, vec!["deleted old.md"]);
    }

    #[test]
    fn missing_target_is_an_error() {
        let directory = TemporaryDirectory::new();
        let message = execute(MODIFY_PATCH, &directory.arguments()).unwrap_err();
        assert!(message.contains("f.md: no such file"), "{message}");
    }

    #[test]
    fn strip_zero_uses_names_as_written() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "one\ntwo\nthree\n");
        let mut arguments = directory.arguments();
        arguments.strip = 0;
        let patch = "--- f.md\n+++ f.md\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";
        execute(patch, &arguments).unwrap();
        assert_eq!(directory.read("f.md"), "one\nTWO\nthree\n");
    }

    #[test]
    fn rejects_parent_directory_paths() {
        let directory = TemporaryDirectory::new();
        let patch = "--- /dev/null\n+++ b/../escape.md\n@@ -0,0 +1 @@\n+bad\n";
        let message = execute(patch, &directory.arguments()).unwrap_err();
        assert!(message.contains("unsafe path"), "{message}");
    }

    #[test]
    fn rejects_absolute_paths() {
        let directory = TemporaryDirectory::new();
        let mut arguments = directory.arguments();
        arguments.strip = 0;
        let patch = "--- /dev/null\n+++ /tmp/escape.md\n@@ -0,0 +1 @@\n+bad\n";
        let message = execute(patch, &arguments).unwrap_err();
        assert!(message.contains("unsafe path"), "{message}");
    }

    #[test]
    fn preserves_crlf_line_endings() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "one\r\ntwo\r\nthree\r\n");
        let patch = "--- a/f.md\n+++ b/f.md\n@@ -1,3 +1,3 @@\n one\r\n-two\r\n+TWO\r\n three\r\n";
        execute(patch, &directory.arguments()).unwrap();
        assert_eq!(directory.read("f.md"), "one\r\nTWO\r\nthree\r\n");
    }

    #[test]
    fn handles_a_missing_trailing_newline() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "one\ntwo");
        let patch = "--- a/f.md\n+++ b/f.md\n@@ -1,2 +1,2 @@\n one\n-two\n\\ No newline at end of file\n+TWO\n\\ No newline at end of file\n";
        execute(patch, &directory.arguments()).unwrap();
        assert_eq!(directory.read("f.md"), "one\nTWO");
    }

    #[test]
    fn empty_patch_is_an_error() {
        let directory = TemporaryDirectory::new();
        let message = execute("", &directory.arguments()).unwrap_err();
        assert!(message.contains("no patches found"), "{message}");
    }

    #[test]
    fn garbage_patch_is_an_error() {
        let directory = TemporaryDirectory::new();
        assert!(execute("this is not a patch\n", &directory.arguments()).is_err());
    }

    #[test]
    fn binary_patches_are_refused() {
        let directory = TemporaryDirectory::new();
        directory.write("img.png", "x");
        let patch = "diff --git a/img.png b/img.png\nindex 1..2 100644\nBinary files a/img.png and b/img.png differ\n";
        let message = execute(patch, &directory.arguments()).unwrap_err();
        assert!(message.contains("binary"), "{message}");
    }

    #[test]
    fn applies_a_git_style_patch_with_headers() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "one\ntwo\nthree\n");
        let patch =
            format!("diff --git a/f.md b/f.md\nindex 1111111..2222222 100644\n{MODIFY_PATCH}");
        execute(&patch, &directory.arguments()).unwrap();
        assert_eq!(directory.read("f.md"), "one\nTWO\nthree\n");
    }

    #[test]
    fn renames_a_file_with_changes() {
        let directory = TemporaryDirectory::new();
        directory.write("old.md", "one\ntwo\nthree\n");
        let patch = "diff --git a/old.md b/new.md\nsimilarity index 66%\nrename from old.md\nrename to new.md\n--- a/old.md\n+++ b/new.md\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";
        let report = execute(patch, &directory.arguments()).unwrap();
        assert!(!directory.exists("old.md"));
        assert_eq!(directory.read("new.md"), "one\nTWO\nthree\n");
        assert_eq!(report, vec!["renamed old.md -> new.md"]);
    }

    #[test]
    fn keeps_file_permissions() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let directory = TemporaryDirectory::new();
            directory.write("f.md", "one\ntwo\nthree\n");
            let full_path = directory.path.join("f.md");
            std::fs::set_permissions(&full_path, std::fs::Permissions::from_mode(0o751)).unwrap();
            execute(MODIFY_PATCH, &directory.arguments()).unwrap();
            let mode = std::fs::metadata(&full_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o751);
        }
    }

    #[test]
    fn leaves_no_temporary_files_behind() {
        let directory = TemporaryDirectory::new();
        directory.write("f.md", "one\ntwo\nthree\n");
        execute(MODIFY_PATCH, &directory.arguments()).unwrap();
        let names: Vec<String> = std::fs::read_dir(&directory.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["f.md"]);
    }

    #[test]
    fn safe_path_accepts_relative_paths() {
        assert_eq!(safe_path("a/b.md").unwrap(), PathBuf::from("a/b.md"));
    }

    #[test]
    fn safe_path_rejects_empty_paths() {
        assert!(safe_path("").is_err());
    }

    #[test]
    fn describe_uses_past_tense_unless_checking() {
        assert_eq!(describe(&Step::Patched("f".into()), false), "patched f");
        assert_eq!(describe(&Step::Patched("f".into()), true), "would patch f");
        assert_eq!(
            describe(&Step::Copied("a".into(), "b".into()), false),
            "copied a -> b"
        );
    }

    #[test]
    fn reversing_a_copy_is_unsupported() {
        let operation = FileOperation::Copy {
            from: "a".into(),
            to: "b".into(),
        };
        assert!(resolve_target(&operation, 0, true).is_err());
    }
}
