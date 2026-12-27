//! Typed reads of committed objects through the public API and real Git.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "integration tests populate and alter files inside their private repository"
)]

use cw_base::Kind;
use cw_git::test_support::{SEARCH_PATH, TestRepo};
use cw_git::{Call, Entry, EntryKind, Error, Git, ObjectId, Rev};
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture() -> Result<TestRepo, Box<dyn std::error::Error>> {
    let repo = TestRepo::new()?;
    fs::create_dir(repo.root().join("docs"))?;
    fs::create_dir(repo.root().join("docs2"))?;
    fs::write(repo.root().join("docs/a.md"), b"a\n")?;
    fs::write(repo.root().join("docs/check.sh"), b"#!/bin/sh\n")?;
    fs::set_permissions(
        repo.root().join("docs/check.sh"),
        fs::Permissions::from_mode(0o755),
    )?;
    symlink("a.md", repo.root().join("docs/link"))?;
    fs::write(repo.root().join("docs2/b.md"), b"b\n")?;
    repo.commit_all("first")?;
    Ok(repo)
}

fn git_text<const N: usize>(
    repo: &TestRepo,
    args: [&str; N],
) -> Result<String, Box<dyn std::error::Error>> {
    Ok(String::from_utf8(repo.git(args)?.stdout)?
        .trim_end()
        .to_owned())
}

fn head(repo: &TestRepo) -> Result<ObjectId, Error> {
    repo.sealed().commit(&Rev::new("HEAD")?)
}

#[test]
fn full_commit_id_and_abbreviation() -> TestResult {
    let repo = fixture()?;
    let id = git_text(&repo, ["rev-parse", "HEAD"])?;
    assert_eq!(head(&repo)?.as_str(), id);
    assert_eq!(repo.sealed().commit(&Rev::new(&id[..7])?)?.as_str(), id);
    Ok(())
}

#[test]
fn invalid_and_unknown_revisions() -> TestResult {
    let repo = fixture()?;
    for rev in ["", "-h", "--all", "HEAD\nHEAD", "HEAD\0"] {
        assert!(
            matches!(Rev::new(rev), Err(Error::RevInvalid { rev: input, .. })
            if input == rev)
        );
    }
    let blob = git_text(&repo, ["rev-parse", "HEAD:docs/a.md"])?;
    for rev in ["no-such-branch", &blob] {
        let result = repo.sealed().commit(&Rev::new(rev)?);
        assert!(matches!(result, Err(Error::RevUnknown { rev: input, .. }) if input == rev));
    }
    Ok(())
}

#[test]
fn an_object_id_is_a_revision() -> TestResult {
    let repo = fixture()?;
    let id = head(&repo)?;
    assert_eq!(Rev::from(&id).as_str(), id.as_str());
    assert_eq!(repo.sealed().commit(&Rev::from(&id))?, id);
    Ok(())
}

#[test]
fn entries_and_blobs_come_from_the_commit() -> TestResult {
    let repo = fixture()?;
    fs::write(repo.root().join("docs/a.md"), b"changed\n")?;
    fs::write(repo.root().join("docs/new.md"), b"new\n")?;
    let git = repo.sealed();
    let id = head(&repo)?;
    let docs = git.entries(&id, "docs")?;
    let listed: Vec<_> = docs
        .iter()
        .map(|error| (error.path.as_slice(), error.kind, error.size))
        .collect();
    assert_eq!(
        listed,
        [
            (&b"a.md"[..], EntryKind::File, Some(2)),
            (&b"check.sh"[..], EntryKind::Executable, Some(10)),
            (&b"link"[..], EntryKind::Link, Some(4)),
        ]
    );
    let objects: Vec<_> = docs.into_iter().map(|entry| entry.object).collect();
    assert_eq!(
        git.blobs(&objects, 16)?,
        [b"a\n".to_vec(), b"#!/bin/sh\n".to_vec(), b"a.md".to_vec()]
    );
    let root = git.entries(&id, "")?;
    let paths: Vec<_> = root.iter().map(|entry| entry.path.as_slice()).collect();
    assert_eq!(
        paths,
        [
            &b"docs/a.md"[..],
            b"docs/check.sh",
            b"docs/link",
            b"docs2/b.md"
        ]
    );
    Ok(())
}

#[test]
fn directory_matches_literally_and_a_file_is_refused() -> TestResult {
    let repo = fixture()?;
    let git = repo.sealed();
    let id = head(&repo)?;
    assert_eq!(git.entries(&id, "docs")?.len(), 3);
    assert_eq!(git.entries(&id, "docs/")?, git.entries(&id, "docs")?);
    assert!(git.entries(&id, "doc*")?.is_empty());
    assert!(git.entries(&id, "none")?.is_empty());
    for dir in ["docs/a.md", "docs/a.md/"] {
        assert!(matches!(
            git.entries(&id, dir),
            Err(Error::NotDirectory { path, .. }) if path == dir
        ));
    }
    Ok(())
}

#[test]
fn earlier_commit_and_replacement_objects() -> TestResult {
    let repo = fixture()?;
    let git = repo.sealed();
    let first = head(&repo)?;
    fs::write(repo.root().join("docs/a.md"), b"second\n")?;
    repo.commit_all("second")?;
    let second = head(&repo)?;
    let old = git.entries(&first, "docs")?.remove(0).object;
    let new = git.entries(&second, "docs")?.remove(0).object;
    assert_eq!(
        git.blobs(&[old.clone(), new.clone()], 20)?,
        [b"a\n".to_vec(), b"second\n".to_vec()]
    );
    repo.git(["replace", old.as_str(), new.as_str()])?;
    assert_eq!(git.blobs(&[old], 2)?, [b"a\n"]);
    Ok(())
}

#[test]
fn ceiling_confines_default_and_allows_explicit_discovery() -> TestResult {
    let repo = fixture()?;
    let rev = Rev::new("HEAD")?;
    let nested = repo.root().join("docs");
    let git = Git::sealed(&nested, Some(SEARCH_PATH.into()));
    assert!(matches!(git.commit(&rev), Err(Error::Failed { .. })));
    let parent = repo.root().parent().ok_or("expected a fixture parent")?;
    let git = git.ceiling(parent);
    assert_eq!(git.commit(&rev)?, head(&repo)?);
    assert_eq!(
        git.entries(&head(&repo)?, "")?,
        repo.sealed().entries(&head(&repo)?, "")?
    );

    fs::create_dir_all(repo.root().join("colon:parent/nested"))?;
    let git = Git::sealed(
        repo.root().join("colon:parent/nested"),
        Some(SEARCH_PATH.into()),
    );
    assert!(matches!(git.commit(&rev), Err(Error::Failed { .. })));
    Ok(())
}

#[test]
fn absent_git_executable_is_unavailable() -> TestResult {
    let repo = fixture()?;
    let empty = repo.root().join("empty");
    fs::create_dir(&empty)?;
    let git = Git::sealed(repo.root(), Some(empty.into_os_string()));
    let error = git
        .commit(&Rev::new("HEAD")?)
        .err()
        .ok_or("expected a start error")?;
    assert_eq!(error.kind(), Kind::Config);
    assert!(matches!(error, Error::Unavailable(_)));
    Ok(())
}

#[test]
fn git_preserves_raw_names_without_canon_rules() -> TestResult {
    let repo = fixture()?;
    let git = repo.sealed();
    let blob = git_text(&repo, ["rev-parse", "HEAD:docs/a.md"])?;
    for name in [
        &b"a\tb\nc.md"[..],
        b"bad\xff.md",
        b".DS_Store",
        b"a\\b",
        b".git",
        b"..",
    ] {
        let mut line = format!("100644 blob {blob}\t").into_bytes();
        line.extend_from_slice(name);
        line.push(0);
        let tree = git.run(&Call::new("mktree").flag("-z").stdin(line))?;
        let tree = String::from_utf8(tree.stdout)?;
        let commit = git_text(&repo, ["commit-tree", tree.trim_end(), "-m", "crafted"])?;
        let entries = git.entries(&git.commit(&Rev::new(&commit)?)?, "")?;
        let [entry] = entries.as_slice() else {
            return Err(format!("expected one entry, got {entries:?}").into());
        };
        assert_eq!(entry.path, name);
        assert_eq!(entry.size, Some(2));
    }
    Ok(())
}

#[test]
fn a_submodule_has_no_blob_size() -> TestResult {
    let repo = fixture()?;
    let id = head(&repo)?;
    let info = format!("160000,{id},docs/sub");
    repo.git(["update-index", "--add", "--cacheinfo", &info])?;
    repo.git(["commit", "-qm", "submodule"])?;
    let entries = repo.sealed().entries(&head(&repo)?, "docs")?;
    let sub = entries
        .iter()
        .find(|entry| entry.path == b"sub")
        .ok_or("no submodule")?;
    assert_eq!(
        (sub.kind, &sub.object, sub.size),
        (EntryKind::Submodule, &id, None)
    );
    Ok(())
}

#[test]
fn missing_objects_are_identified_in_listings_and_batches() -> TestResult {
    let repo = fixture()?;
    let id = head(&repo)?;
    let git = repo.sealed();
    let object = git.entries(&id, "docs2")?.remove(0).object;
    let (dir, file) = object.as_str().split_at(2);
    fs::remove_file(repo.root().join(format!(".git/objects/{dir}/{file}")))?;
    assert!(matches!(
        git.entries(&id, "docs2"),
        Err(Error::ObjectMissing { object: missing, .. }) if missing == object
    ));
    assert!(matches!(
        git.blobs(std::slice::from_ref(&object), 0),
        Err(Error::ObjectMissing { object: missing, .. }) if missing == object
    ));
    Ok(())
}

#[test]
fn blob_limit_counts_payload_bytes_and_repeated_ids() -> TestResult {
    let repo = fixture()?;
    let git = repo.sealed();
    let id = head(&repo)?;
    let object = git.entries(&id, "docs2")?.remove(0).object;
    let twice = [object.clone(), object];
    assert_eq!(git.blobs(&twice, 4)?, [b"b\n", b"b\n"]);
    assert!(matches!(
        git.blobs(&twice, 3),
        Err(Error::TooLarge { limit: 3, .. })
    ));
    assert!(matches!(
        git.blobs(&[id], 0),
        Err(Error::Unreadable {
            call: "cat-file",
            ..
        })
    ));
    assert!(git.blobs(&[], 0)?.is_empty());

    fs::write(repo.root().join("large"), vec![b'x'; 16_384])?;
    repo.commit_all("large blob")?;
    let large = git
        .entries(&head(&repo)?, "")?
        .into_iter()
        .find(|entry| entry.path == b"large")
        .ok_or("missing large blob")?;
    assert!(matches!(
        git.blobs(&[large.object], 2),
        Err(Error::TooLarge { limit: 2, .. })
    ));
    Ok(())
}

#[test]
fn a_commit_with_an_empty_tree_has_no_entries() -> TestResult {
    let repo = TestRepo::new()?;
    let tree = git_text(&repo, ["mktree"])?;
    let commit = git_text(&repo, ["commit-tree", &tree, "-m", "empty tree"])?;
    let id = repo.sealed().commit(&Rev::new(&commit)?)?;
    assert!(repo.sealed().entries(&id, "")?.is_empty());
    Ok(())
}

#[test]
fn sha256_ids_and_binary_blobs_round_trip() -> TestResult {
    let repo = TestRepo::new()?;
    let root = repo.root().join("sha256");
    fs::create_dir(&root)?;
    let git = Git::sealed(&root, Some(SEARCH_PATH.into()));
    git.run(&Call::new("init").value("--object-format", "sha256"))?;
    for (name, value) in [
        ("user.name", "Test User"),
        ("user.email", "test@example.invalid"),
    ] {
        git.run(&Call::new("config").flag("--local").flag(name).flag(value))?;
    }
    let bytes = b"\0line\n\xff\0";
    fs::write(root.join("binary"), bytes)?;
    git.run(&Call::new("add").path("binary"))?;
    git.run(&Call::new("commit").value("-m", "SHA-256 fixture"))?;
    let commit = git.commit(&Rev::new("HEAD")?)?;
    assert_eq!(commit.as_str().len(), 64);
    let [entry]: [Entry; 1] = git
        .entries(&commit, "")?
        .try_into()
        .map_err(|_| "expected one entry")?;
    assert_eq!(entry.object.as_str().len(), 64);
    assert_eq!(git.blobs(&[entry.object], 8)?, [bytes]);
    Ok(())
}

#[test]
fn entry_reads_one_path_of_each_kind() -> TestResult {
    let repo = fixture()?;
    let id = head(&repo)?;
    repo.git([
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{id},docs/sub"),
    ])?;
    repo.git(["commit", "-qm", "submodule"])?;
    let git = repo.sealed();
    let id = head(&repo)?;
    let listed = git.entries(&id, "docs")?;
    for (path, name, kind, size) in [
        ("docs/a.md", &b"a.md"[..], EntryKind::File, Some(2)),
        (
            "docs/check.sh",
            b"check.sh",
            EntryKind::Executable,
            Some(10),
        ),
        ("docs/link", b"link", EntryKind::Link, Some(4)),
        ("docs/sub", b"sub", EntryKind::Submodule, None),
    ] {
        let entry = git.entry(&id, path)?.ok_or("missing entry")?;
        assert_eq!((entry.kind, entry.size), (kind, size), "{path}");
        assert_eq!(entry.path, path.as_bytes());
        let listing = listed
            .iter()
            .find(|candidate| candidate.path == name)
            .ok_or("not listed")?;
        assert_eq!(entry.object, listing.object);
    }
    let top = git.entry(&id, "docs2/b.md")?.ok_or("missing entry")?;
    assert_eq!((top.kind, top.size), (EntryKind::File, Some(2)));
    Ok(())
}

#[test]
fn entry_is_absent_or_refuses_a_directory() -> TestResult {
    let repo = fixture()?;
    let git = repo.sealed();
    let id = head(&repo)?;
    for path in [
        "none",
        "docs/none",
        "docs/a.md/",
        "doc*",
        "docs/a.md/x",
        "dosc",
    ] {
        assert_eq!(git.entry(&id, path)?, None, "{path}");
    }
    for path in ["docs", "docs/", "docs2", "", "/"] {
        let error = git.entry(&id, path).err().ok_or("expected a refusal")?;
        assert!(matches!(&error, Error::NotFile { path: input, .. } if input == path));
        assert_eq!(error.kind(), Kind::Refused);
    }
    assert!(matches!(
        git.entry(&id, "../escape"),
        Err(Error::NotFile { .. })
    ));
    Ok(())
}

#[test]
fn entry_reports_a_missing_link_blob() -> TestResult {
    let repo = fixture()?;
    let id = head(&repo)?;
    let git = repo.sealed();
    let link = git.entry(&id, "docs/link")?.ok_or("missing entry")?;
    let (dir, file) = link.object.as_str().split_at(2);
    fs::remove_file(repo.root().join(format!(".git/objects/{dir}/{file}")))?;
    assert!(matches!(
        git.entry(&id, "docs/link"),
        Err(Error::ObjectMissing { object, .. }) if object == link.object
    ));
    assert!(matches!(
        git.entries(&id, "docs"),
        Err(Error::ObjectMissing { object, .. }) if object == link.object
    ));
    Ok(())
}

#[test]
fn listing_cap_is_caller_set_and_typed() -> TestResult {
    let repo = fixture()?;
    let git = repo.sealed();
    let id = head(&repo)?;
    let output = repo.git(["ls-tree", "-r", "-z", "--long", "--full-tree", "HEAD"])?;
    let size = u64::try_from(output.stdout.len())?;
    assert_eq!(git.entries_limited(&id, "", size)?, git.entries(&id, "")?);
    assert!(matches!(
        git.entries_limited(&id, "", size - 1),
        Err(Error::TooLarge { limit, .. }) if limit == size - 1
    ));
    assert!(matches!(
        git.entries_limited(&id, "", 0),
        Err(Error::TooLarge { limit: 0, .. })
    ));
    // A cap past usize still works.
    assert_eq!(git.entries_limited(&id, "docs", u64::MAX)?.len(), 3);
    Ok(())
}

#[test]
fn entries_keeps_the_one_mebibyte_default() -> TestResult {
    let repo = fixture()?;
    let git = repo.sealed();
    let blob = git_text(&repo, ["rev-parse", "HEAD:docs/a.md"])?;
    let mut lines = Vec::new();
    for index in 0..12_000 {
        lines.extend_from_slice(format!("100644 blob {blob}\tentry-{index:0>90}\0").as_bytes());
    }
    let tree = git.run(&Call::new("mktree").flag("-z").stdin(lines))?;
    let tree = String::from_utf8(tree.stdout)?;
    let commit = git_text(&repo, ["commit-tree", tree.trim_end(), "-m", "wide"])?;
    let id = git.commit(&Rev::new(&commit)?)?;
    assert!(matches!(
        git.entries(&id, ""),
        Err(Error::TooLarge {
            limit: 1_048_576,
            ..
        })
    ));
    assert_eq!(git.entries_limited(&id, "", 4 << 20)?.len(), 12_000);
    Ok(())
}

#[test]
fn a_path_no_tree_can_hold_is_refused_before_git_starts() -> TestResult {
    let repo = fixture()?;
    let id = head(&repo)?;
    // With no Git to find, a call that started it would be `Unavailable`.
    let empty = repo.root().join("empty");
    fs::create_dir(&empty)?;
    let git = Git::sealed(repo.root(), Some(empty.into_os_string()));
    for path in [
        ".",
        "..",
        "./docs",
        "docs/.",
        "docs/..",
        "docs/../docs2",
        "docs//a.md",
        "/",
        "/docs",
    ] {
        let entry = git.entry(&id, path);
        assert!(
            matches!(&entry, Err(Error::NotFile { path: named, .. }) if named == path),
            "{path}: {entry:?}"
        );
        let entries = git.entries(&id, path);
        assert!(
            matches!(&entries, Err(Error::NotDirectory { path: named, .. }) if named == path),
            "{path}: {entries:?}"
        );
    }
    Ok(())
}

#[test]
fn names_holding_dots_and_trailing_slashes_are_still_read() -> TestResult {
    let repo = TestRepo::new()?;
    fs::create_dir(repo.root().join("..."))?;
    fs::write(repo.root().join(".../.hidden..md"), b"dots\n")?;
    fs::write(repo.root().join("\u{e9}.md"), b"accent\n")?;
    repo.commit_all("first")?;
    let git = repo.sealed();
    let id = head(&repo)?;
    let entry = git
        .entry(&id, ".../.hidden..md")?
        .ok_or("expected a file")?;
    assert_eq!(entry.path, b".../.hidden..md");
    assert_eq!(git.entries(&id, "...//")?.len(), 1);
    assert!(git.entry(&id, "\u{e9}.md")?.is_some());
    // A decomposed spelling answers as Git does: it finds the composed name
    // where Git composes path arguments, and nothing elsewhere.
    let decomposed = git.entry(&id, "e\u{301}.md")?;
    if let Some(found) = decomposed {
        assert_eq!(found.path, "\u{e9}.md".as_bytes());
    }
    Ok(())
}
