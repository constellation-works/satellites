//! How a grant found by walking a directory is told from one a caller named.

#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "grant fixture: builds the directories, files and links a boundary is compiled over"
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::landlock::{Boundary, Compiled, Extra, Grant, PathGrant, carve_out, grants_read};

fn root() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().canonicalize().expect("canonical root");
    (temp, path)
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    std::fs::write(path, contents).expect("write file");
}

fn compile(boundary: &Boundary) -> Compiled {
    boundary.grants(Extra::default()).expect("compile boundary")
}

fn grant_of(compiled: &Compiled, path: &Path) -> Option<Grant> {
    compiled
        .grants
        .iter()
        .find(|grant| grant.path == path)
        .map(|grant| grant.grant)
}

fn writes(compiled: &Compiled, path: &Path) -> bool {
    compiled.grants.iter().any(|grant| grant.writes(path))
}

/// A grant found by walking a directory may vanish before the ruleset opens
/// it; a path the boundary names itself may not.
#[test]
fn grants_found_by_walking_are_marked_and_named_ones_are_not() {
    let (_temp, root) = root();
    write(&root.join("keep/file"), "KEEP");
    write(&root.join("secrets/key"), "SECRET");

    let carved = compile(&Boundary {
        read: vec![root.clone()],
        read_denies: vec![root.join("secrets")],
        ..Boundary::default()
    });
    let sibling = carved
        .grants
        .iter()
        .find(|grant| grant.path == root.join("keep"))
        .expect("the walk grants the sibling it found");
    assert!(sibling.allow_vanished, "{sibling:?}");

    let whole = compile(&Boundary {
        read: vec![root.join("keep")],
        ..Boundary::default()
    });
    assert!(whole.grants.iter().all(|grant| !grant.allow_vanished));
}

/// A carved grant names where it leads. A named one must exist; an
/// enumerated one that is gone grants nothing.
#[test]
fn a_carved_extra_grant_is_compiled_at_its_physical_path() {
    let (_temp, root) = root();
    write(&root.join("tool/bin/run"), "BIN");
    std::os::unix::fs::symlink(root.join("tool"), root.join("alias")).expect("a link");
    let carved = [
        PathGrant::read_tree(root.join("alias")),
        PathGrant::read_tree(root.join("tool/bin/..")),
        PathGrant::read_tree(root.join("absent")).enumerated(),
    ];

    let compiled = Boundary::default()
        .grants(Extra {
            carved: &carved,
            uncarved: &[],
        })
        .expect("compile");

    assert_eq!(compiled.grants, [PathGrant::read_tree(root.join("tool"))]);

    let named = [PathGrant::write_tree(root.join("absent"))];
    let refused = Boundary {
        write: vec![root.join("output")],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &named,
        uncarved: &[],
    });

    assert!(
        matches!(refused, Err(Error::Unresolved { .. })),
        "{refused:?}"
    );
    assert!(!root.join("output").exists(), "nothing is created first");
}

#[test]
fn a_carved_extra_write_only_grant_is_kept_when_it_overlaps_a_restriction() {
    let (_temp, root) = root();
    let tool = root.join("tool");
    let config = tool.join("config");
    let key = config.join("hosts.yml");
    let env_file = tool.join(".env");
    write(&key, "TOKEN");
    write(&env_file, "SECRET");

    let grants = [
        PathGrant::write_only_tree(tool.clone()),
        PathGrant::write_only_tree(config.clone()),
        PathGrant::write_only_file(key.clone()),
        PathGrant::write_only_file(env_file.clone()).enumerated(),
    ];
    let compiled = Boundary {
        read_denies: vec![config.clone()],
        read_exclusions: vec![env_file.display().to_string()],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &grants,
        uncarved: &[],
    })
    .expect("compile");

    assert_eq!(compiled.grants, grants);
    assert!(writes(&compiled, &tool.join("created-later")));
    assert!(writes(&compiled, &key));
    assert!(writes(&compiled, &env_file));
    assert!(!grants_read(&compiled.grants, &key));
    assert!(!grants_read(&compiled.grants, &env_file));
    assert!(compiled.notices.is_empty(), "{:?}", compiled.notices);
}

#[test]
fn a_carved_extra_write_tree_above_a_read_deny_keeps_writes_and_carves_reads() {
    let (_temp, root) = root();
    let data = root.join("data");
    write(&data.join("public.txt"), "PUBLIC");
    write(&data.join("private/key"), "SECRET");
    let named = PathGrant::write_tree(data.clone());

    let compiled = Boundary {
        read_denies: vec![data.join("private")],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: std::slice::from_ref(&named),
        uncarved: &[],
    })
    .expect("compile");

    let root_grant = compiled
        .grants
        .iter()
        .find(|grant| grant.path == data)
        .expect("root grant");
    assert_eq!(root_grant.grant, Grant::WriteOnlyTree);
    assert!(!root_grant.allow_vanished);
    let sibling = compiled
        .grants
        .iter()
        .find(|grant| grant.path == data.join("public.txt"))
        .expect("walked sibling grant");
    assert_eq!(sibling.grant, Grant::WriteFile);
    assert!(sibling.allow_vanished);
    assert!(writes(&compiled, &data.join("private/key")));
    assert!(writes(&compiled, &data.join("private/created-later")));
    assert!(!grants_read(&compiled.grants, &data.join("private/key")));
    assert!(!grants_read(
        &compiled.grants,
        &data.join("private/created-later")
    ));
    assert!(writes(&compiled, &data.join("public.txt")));
    assert!(grants_read(&compiled.grants, &data.join("public.txt")));
    assert!(compiled.notices.is_empty(), "{:?}", compiled.notices);
}

#[test]
fn a_carved_extra_write_tree_above_a_read_exclusion_keeps_writes_and_carves_reads() {
    let (_temp, root) = root();
    let app = root.join("app");
    write(&app.join(".env"), "TOKEN");
    write(&app.join("main.rs"), "CODE");

    let compiled = Boundary {
        read_exclusions: vec![app.join(".env").display().to_string()],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &[PathGrant::write_tree(app.clone()).enumerated()],
        uncarved: &[],
    })
    .expect("compile");

    assert_eq!(grant_of(&compiled, &app), Some(Grant::WriteOnlyTree));
    assert_eq!(
        grant_of(&compiled, &app.join(".env")),
        Some(Grant::WriteOnlyFile)
    );
    assert!(compiled.grants.iter().all(|grant| grant.allow_vanished));
    assert!(writes(&compiled, &app.join(".env")));
    assert!(!grants_read(&compiled.grants, &app.join(".env")));
    assert!(writes(&compiled, &app.join("main.rs")));
    assert!(grants_read(&compiled.grants, &app.join("main.rs")));
}

#[test]
fn a_carved_extra_write_grant_inside_a_restriction_downgrades_to_write_only() {
    let (_temp, root) = root();
    let vault = root.join("vault");
    let inner = vault.join("inner");
    let key = inner.join("key");
    let env_file = root.join("app/.env");
    write(&key, "SECRET");
    write(&env_file, "TOKEN");

    let compiled = Boundary {
        read_denies: vec![vault],
        read_exclusions: vec![env_file.display().to_string()],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &[
            PathGrant::write_tree(inner.clone()),
            PathGrant::write_file(key.clone()).enumerated(),
            PathGrant::write_file(env_file.clone()),
        ],
        uncarved: &[],
    })
    .expect("compile");

    assert_eq!(
        compiled.grants,
        [
            PathGrant::write_only_tree(inner.clone()),
            PathGrant::write_only_file(key.clone()).enumerated(),
            PathGrant::write_only_file(env_file.clone()),
        ]
    );
    assert!(writes(&compiled, &inner.join("created-later")));
    assert!(writes(&compiled, &key));
    assert!(writes(&compiled, &env_file));
    assert!(!grants_read(&compiled.grants, &key));
    assert!(!grants_read(&compiled.grants, &env_file));
}

/// Repeats collapse, and the named spelling wins: a named target must not be
/// softened into one that may vanish silently.
#[test]
fn a_repeated_grant_is_kept_once_and_stays_required_if_any_spelling_named_it() {
    let (_temp, root) = root();
    write(&root.join("file"), "F");
    let named = PathGrant::read_file(root.join("file"));

    let compiled = Boundary::default()
        .grants(Extra {
            carved: &[],
            uncarved: &[
                named.clone().enumerated(),
                named.clone(),
                named.clone().enumerated(),
            ],
        })
        .expect("compile");

    assert_eq!(compiled.grants, [named]);
}

#[test]
fn carve_out_leaves_the_holding_directory_list_only() {
    let (_temp, root) = root();
    write(&root.join("config/hosts.yml"), "TOKEN");
    write(&root.join("config/settings.yml"), "PLAIN");
    let denied = BTreeSet::from([root.join("config/hosts.yml")]);

    let grants = carve_out(&root, &denied).expect("carve");

    assert!(!grants_read(&grants, &root.join("config/hosts.yml")));
    assert!(grants_read(&grants, &root.join("config/settings.yml")));
    assert!(grants.contains(&PathGrant::list_only(root.clone())));
    assert!(grants.contains(&PathGrant::list_only(root.join("config")).enumerated()));
}
