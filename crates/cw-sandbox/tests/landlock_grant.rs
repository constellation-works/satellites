//! Landlock grant compilation, through the public API. Nothing here needs a
//! Linux kernel: the grants are computed from the filesystem alone.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "grant fixture: builds the directories, files and links a boundary is compiled over"
)]

use cw_sandbox::landlock::{
    Boundary, Compiled, Extra, Grant, MINIMUM_ABI, NETWORK_ABI, Notice, PathGrant, Scope,
    WRITE_ABI, abi, carve_out, grants_read, probe,
};
use cw_sandbox::{Error, Right};
use std::collections::BTreeSet;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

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

/// No grant sits at or above `path` with a right that reaches it: not a
/// tree, and not a list-only directory either.
fn has_no_granted_ancestor(compiled: &Compiled, path: &Path) -> bool {
    compiled
        .grants
        .iter()
        .all(|grant| !path.starts_with(&grant.path))
}

#[test]
fn a_scope_is_refused_below_the_abi_each_right_needs() {
    let reads = Scope {
        confine_writes: false,
        deny_tcp: false,
    };
    let writes = Scope {
        confine_writes: true,
        deny_tcp: false,
    };
    let tcp = Scope {
        confine_writes: true,
        deny_tcp: true,
    };
    let refused = |scope: Scope, abi: i64| match scope.require(abi) {
        Err(Error::Unsupported {
            right, required, ..
        }) => Some((right, required)),
        Ok(_) | Err(_) => None,
    };

    assert_eq!(refused(reads, -1), Some((Right::Ruleset, MINIMUM_ABI)));
    assert_eq!(
        refused(reads, MINIMUM_ABI - 1),
        Some((Right::Ruleset, MINIMUM_ABI))
    );
    assert_eq!(
        reads.require(MINIMUM_ABI).expect("reads at the minimum"),
        reads
    );

    // Confining writes needs the truncate right even with no write root.
    assert_eq!(
        refused(writes, WRITE_ABI - 1),
        Some((Right::Write, WRITE_ABI))
    );
    assert_eq!(writes.require(WRITE_ABI).expect("writes at ABI 3"), writes);

    assert_eq!(
        refused(tcp, NETWORK_ABI - 1),
        Some((Right::Tcp, NETWORK_ABI))
    );
    assert_eq!(tcp.require(NETWORK_ABI).expect("tcp at ABI 4"), tcp);
}

#[test]
fn a_refused_scope_names_both_abis_and_is_a_refusal() {
    let error = Scope {
        confine_writes: true,
        deny_tcp: false,
    }
    .require(2)
    .expect_err("ABI 2 cannot confine truncate");

    let message = error.to_string();
    assert!(message.contains("Landlock ABI 3"), "{message}");
    assert!(message.contains("supports ABI 2"), "{message}");
    assert_eq!(error.kind(), cw_base::Kind::Refused);
}

#[test]
fn the_probe_reports_the_abi_the_kernel_answered() {
    let probe = probe();
    assert_eq!(probe.abi, abi());
    assert_eq!(probe.available, probe.abi >= MINIMUM_ABI);
    assert!(!probe.detail.is_empty());
    if cfg!(not(target_os = "linux")) {
        assert!(!probe.available);
        assert!(probe.detail.contains("not Linux"), "{}", probe.detail);
    }
}

#[test]
fn a_read_root_with_no_restriction_is_one_tree_grant() {
    let (_temp, root) = root();
    write(&root.join("a/file.txt"), "A");

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        ..Boundary::default()
    });

    assert_eq!(compiled.grants, [PathGrant::read_tree(root.clone())]);
    assert!(compiled.notices.is_empty());
    assert!(grants_read(&compiled.grants, &root.join("a/file.txt")));
    assert!(grants_read(&compiled.grants, &root.join("not/yet/created")));
}

#[test]
fn an_absent_read_root_grants_nothing_and_is_not_created() {
    let (_temp, root) = root();
    let absent = root.join("absent");

    let compiled = compile(&Boundary {
        read: vec![absent.clone()],
        ..Boundary::default()
    });

    assert!(compiled.grants.is_empty());
    assert!(!absent.exists());
}

/// A read deny keeps no granted ancestor, so the denied directory cannot be
/// listed either; its siblings are granted one by one.
#[test]
fn a_read_deny_keeps_no_granted_ancestor_and_its_siblings_stay_readable() {
    let (_temp, root) = root();
    write(&root.join("state/secrets/key"), "SECRET");
    write(&root.join("state/public/readme"), "PUBLIC");
    write(&root.join("top.txt"), "TOP");
    let denied = root.join("state/secrets");

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        read_denies: vec![denied.clone()],
        ..Boundary::default()
    });

    assert!(!grants_read(&compiled.grants, &denied.join("key")));
    assert!(has_no_granted_ancestor(&compiled, &denied));
    assert_eq!(
        grant_of(&compiled, &root.join("state/public")),
        Some(Grant::ReadTree)
    );
    assert_eq!(
        grant_of(&compiled, &root.join("top.txt")),
        Some(Grant::ReadFile)
    );
    assert!(grants_read(
        &compiled.grants,
        &root.join("state/public/readme")
    ));
}

/// A deny on a path that does not exist yet still strips its ancestors, so a
/// directory created there after the child starts is not readable.
#[test]
fn a_read_deny_on_an_absent_path_holds_for_a_name_created_later() {
    let (_temp, root) = root();
    write(&root.join("state/public/readme"), "PUBLIC");
    let later = root.join("state/later");

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        read_denies: vec![later.clone()],
        ..Boundary::default()
    });

    assert!(!grants_read(&compiled.grants, &later.join("key")));
    assert!(has_no_granted_ancestor(&compiled, &later));
    assert!(grants_read(
        &compiled.grants,
        &root.join("state/public/readme")
    ));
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

/// A read exclusion keeps its directory listable, unlike a read deny.
#[test]
fn an_exact_read_exclusion_leaves_its_directory_listable() {
    let (_temp, root) = root();
    write(&root.join("app/.env"), "TOKEN");
    write(&root.join("app/main.rs"), "CODE");
    let excluded = root.join("app/.env");

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        read_exclusions: vec![excluded.display().to_string()],
        ..Boundary::default()
    });

    assert!(!grants_read(&compiled.grants, &excluded));
    assert_eq!(
        grant_of(&compiled, &root.join("app")),
        Some(Grant::ListOnly)
    );
    assert_eq!(grant_of(&compiled, &root), Some(Grant::ListOnly));
    assert!(grants_read(&compiled.grants, &root.join("app/main.rs")));
    assert!(
        compiled.notices.is_empty(),
        "an exact rule holds for later names"
    );
}

#[test]
fn a_subtree_read_exclusion_is_carved_whether_or_not_it_exists() {
    let (_temp, root) = root();
    write(&root.join("app/main.rs"), "CODE");
    let vault = root.join("app/vault");

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        read_exclusions: vec![format!("{}/**", vault.display())],
        ..Boundary::default()
    });

    assert!(!grants_read(&compiled.grants, &vault.join("created-later")));
    assert!(grants_read(&compiled.grants, &root.join("app/main.rs")));
    assert!(compiled.notices.is_empty());
}

/// A wildcard exclusion is carved at what it matches now, and says so.
#[test]
fn a_wildcard_read_exclusion_is_held_for_its_current_matches_and_reported() {
    let (_temp, root) = root();
    write(&root.join("a/.env"), "A");
    write(&root.join("b/deep/.env"), "B");
    write(&root.join("b/code.rs"), "CODE");
    let rule = format!("{}/**/.env", root.display());

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        read_exclusions: vec![rule.clone()],
        ..Boundary::default()
    });

    assert!(!grants_read(&compiled.grants, &root.join("a/.env")));
    assert!(!grants_read(&compiled.grants, &root.join("b/deep/.env")));
    assert!(grants_read(&compiled.grants, &root.join("b/code.rs")));
    assert_eq!(
        compiled.notices,
        [Notice::ExclusionsHeldAtCompile { rules: vec![rule] }]
    );
}

/// The roots are physical, so a rule written through a symbolic link has to
/// be resolved before it is compared with them, or it is taken for a rule
/// about some other tree and withholds nothing.
#[test]
fn a_wildcard_read_exclusion_written_through_a_link_is_held() {
    let (_temp, base) = root();
    let root = base.join("root");
    write(&root.join("app/token.env"), "TOKEN");
    write(&root.join("app/main.rs"), "CODE");
    symlink(&root, base.join("link")).expect("link to the root");
    symlink(root.join("app"), base.join("app-link")).expect("link beneath the root");

    for rule in [
        format!("{}/link/**/*.env", base.display()),
        format!("{}/app-link/*.env", base.display()),
        format!("{}/link/app/../app/t*", base.display()),
    ] {
        let compiled = compile(&Boundary {
            read: vec![root.clone()],
            read_exclusions: vec![rule.clone()],
            ..Boundary::default()
        });

        assert!(
            !grants_read(&compiled.grants, &root.join("app/token.env")),
            "{rule}: {:?}",
            compiled.grants
        );
        assert!(grants_read(&compiled.grants, &root.join("app/main.rs")));
        assert_eq!(
            compiled.notices,
            [Notice::ExclusionsHeldAtCompile { rules: vec![rule] }],
            "the notice names the rule as the caller wrote it"
        );
    }
}

/// A link can resolve to a directory whose name holds a wildcard character.
/// The resolved directory is walked as the path it is: read again as glob
/// text, it would also name the sibling the wildcard matches, and withhold
/// that instead.
#[test]
fn a_wildcard_in_a_resolved_directory_name_is_itself_and_spares_its_sibling() {
    for (named, sibling) in [("ro*t", "roxt"), ("wh?t", "what")] {
        let (_temp, base) = root();
        write(&base.join(named).join("app/token.env"), "TOKEN");
        write(&base.join(sibling).join("app/other.env"), "OTHER");
        symlink(base.join(named), base.join("link")).expect("link");
        let rule = format!("{}/link/app/*.env", base.display());

        let compiled = compile(&Boundary {
            read: vec![base.clone()],
            read_exclusions: vec![rule.clone()],
            ..Boundary::default()
        });

        assert!(
            !grants_read(&compiled.grants, &base.join(named).join("app/token.env")),
            "{named}: the file the rule names is withheld"
        );
        assert!(
            grants_read(&compiled.grants, &base.join(sibling).join("app/other.env")),
            "{named}: a sibling the rule never named stays readable"
        );
        assert_eq!(
            compiled.notices,
            [Notice::ExclusionsHeldAtCompile { rules: vec![rule] }]
        );
    }
}

/// A link can resolve to a directory whose name is not UTF-8. Written out
/// as text the name would become the replacement character, which is some
/// other directory's name.
#[cfg(target_os = "linux")]
#[test]
fn a_resolved_directory_name_that_is_not_utf8_keeps_its_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let (_temp, base) = root();
    let named = base.join(OsStr::from_bytes(b"caf\xe9"));
    let sibling = base.join("caf\u{fffd}");
    write(&named.join("token.env"), "TOKEN");
    write(&sibling.join("other.env"), "OTHER");
    symlink(&named, base.join("link")).expect("link");

    let compiled = compile(&Boundary {
        read: vec![base.clone()],
        read_exclusions: vec![format!("{}/link/*.env", base.display())],
        ..Boundary::default()
    });

    assert!(
        !grants_read(&compiled.grants, &named.join("token.env")),
        "the file the rule names is withheld: {:?}",
        compiled.grants
    );
    assert!(
        grants_read(&compiled.grants, &sibling.join("other.env")),
        "the directory named by the replacement character is another directory"
    );
}

/// A backslash is a character of a file name. Read as a separator it would
/// split the name in two, and a one-segment wildcard would miss the file.
#[test]
fn a_wildcard_read_exclusion_withholds_a_name_that_holds_a_backslash() {
    let (_temp, base) = root();
    write(&base.join("app/a\\b.env"), "TOKEN");
    write(&base.join("app/main.rs"), "CODE");

    let compiled = compile(&Boundary {
        read: vec![base.clone()],
        read_exclusions: vec![format!("{}/app/*.env", base.display())],
        ..Boundary::default()
    });

    assert!(
        !grants_read(&compiled.grants, &base.join("app/a\\b.env")),
        "the file is withheld: {:?}",
        compiled.grants
    );
    assert!(grants_read(&compiled.grants, &base.join("app/main.rs")));
}

/// A wildcard covers a name that is not UTF-8, and the path withheld keeps
/// its bytes. A rule that holds U+FFFD names the file really called that,
/// and leaves the sibling whose name is not UTF-8 alone.
#[cfg(target_os = "linux")]
#[test]
fn a_wildcard_read_exclusion_tells_a_name_that_is_not_utf8_from_its_sibling() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let (_temp, base) = root();
    let bytes = base.join("app").join(OsStr::from_bytes(b"caf\xe9.env"));
    let named = base.join("app/caf\u{fffd}.env");
    write(&bytes, "BYTES");
    write(&named, "NAMED");
    write(&base.join("app/main.rs"), "CODE");
    let excluding = |tail: &str| {
        compile(&Boundary {
            read: vec![base.clone()],
            read_exclusions: vec![format!("{}/app/{tail}", base.display())],
            ..Boundary::default()
        })
    };

    let every = excluding("*.env");
    assert!(!grants_read(&every.grants, &bytes), "{:?}", every.grants);
    assert!(!grants_read(&every.grants, &named), "{:?}", every.grants);
    assert!(grants_read(&every.grants, &base.join("app/main.rs")));

    let one = excluding("*\u{fffd}.env");
    assert!(!grants_read(&one.grants, &named), "{:?}", one.grants);
    assert!(grants_read(&one.grants, &bytes), "{:?}", one.grants);
}

/// A wildcard rule that cannot reach any granted path is not walked at all.
#[test]
fn a_wildcard_read_exclusion_outside_every_grant_carves_nothing() {
    let (_temp, root) = root();
    write(&root.join("granted/file"), "G");
    write(&root.join("elsewhere/.env"), "E");

    let compiled = compile(&Boundary {
        read: vec![root.join("granted")],
        read_exclusions: vec![format!("{}/elsewhere/*.env", root.display())],
        ..Boundary::default()
    });

    assert_eq!(
        compiled.grants,
        [PathGrant::read_tree(root.join("granted"))]
    );
    assert!(compiled.notices.is_empty());
}

#[test]
fn a_read_root_at_or_beneath_a_read_exclusion_is_not_granted() {
    let (_temp, root) = root();
    write(&root.join("vault/inner/key"), "KEY");

    let compiled = compile(&Boundary {
        read: vec![root.join("vault/inner")],
        read_exclusions: vec![format!("{}/vault/**", root.display())],
        ..Boundary::default()
    });

    assert!(compiled.grants.is_empty(), "{:?}", compiled.grants);
}

/// Grants are a union: a caller's extra grant above a denied tree would hand
/// back what the boundary withheld, so it is carved like a root.
#[test]
fn a_carved_extra_grant_is_narrowed_and_an_uncarved_one_is_added_as_given() {
    let (_temp, root) = root();
    write(&root.join("tool/config/hosts.yml"), "TOKEN");
    write(&root.join("tool/bin/run"), "BIN");
    let denied = root.join("tool/config");
    let tool = PathGrant::read_tree(root.join("tool"));
    let boundary = Boundary {
        read_denies: vec![denied.clone()],
        ..Boundary::default()
    };

    let carved = boundary
        .grants(Extra {
            carved: std::slice::from_ref(&tool),
            uncarved: &[],
        })
        .expect("compile");
    assert!(!grants_read(&carved.grants, &denied.join("hosts.yml")));
    assert!(has_no_granted_ancestor(&carved, &denied));
    assert!(grants_read(&carved.grants, &root.join("tool/bin/run")));

    let uncarved = boundary
        .grants(Extra {
            carved: &[],
            uncarved: std::slice::from_ref(&tool),
        })
        .expect("compile");
    assert_eq!(uncarved.grants, [tool]);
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
fn a_carved_extra_grant_inside_a_restriction_is_dropped() {
    let (_temp, root) = root();
    write(&root.join("tool/config/hosts.yml"), "TOKEN");

    let compiled = Boundary {
        read_denies: vec![root.join("tool")],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &[
            PathGrant::read_tree(root.join("tool/config")),
            PathGrant::read_file(root.join("tool/config/hosts.yml")),
        ],
        uncarved: &[],
    })
    .expect("compile");

    assert!(compiled.grants.is_empty(), "{:?}", compiled.grants);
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

#[test]
fn a_carved_extra_write_grant_beneath_a_reallowed_read_root_stays_read_write() {
    let (_temp, root) = root();
    let plugins = root.join("plugins");
    let own = plugins.join("mine");
    let own_state = own.join("state");
    let own_file = own_state.join("db");
    let other = plugins.join("other");
    let other_file = other.join("db");
    write(&own_file, "MINE");
    write(&other_file, "OTHER");

    let compiled = Boundary {
        read: vec![own],
        read_denies: vec![plugins],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &[
            PathGrant::write_tree(own_state.clone()),
            PathGrant::write_file(own_file.clone()),
            PathGrant::write_tree(other.clone()),
            PathGrant::write_file(other_file.clone()),
        ],
        uncarved: &[],
    })
    .expect("compile");

    assert_eq!(grant_of(&compiled, &own_state), Some(Grant::WriteTree));
    assert_eq!(grant_of(&compiled, &own_file), Some(Grant::WriteFile));
    assert_eq!(grant_of(&compiled, &other), Some(Grant::WriteOnlyTree));
    assert_eq!(grant_of(&compiled, &other_file), Some(Grant::WriteOnlyFile));
    assert!(grants_read(&compiled.grants, &own_file));
    assert!(writes(&compiled, &own_file));
    assert!(!grants_read(&compiled.grants, &other_file));
    assert!(writes(&compiled, &other_file));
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
fn a_write_root_with_no_restriction_is_granted_whole_and_created_if_absent() {
    let (_temp, root) = root();
    let state = root.join("state/data");

    let compiled = compile(&Boundary {
        write: vec![state.clone()],
        ..Boundary::default()
    });

    assert!(
        state.is_dir(),
        "a rule cannot bind to an inode that is not there"
    );
    assert_eq!(compiled.grants, [PathGrant::write_tree(state.clone())]);
    assert!(grants_read(&compiled.grants, &state.join("file")));
    assert!(writes(&compiled, &state.join("file")));
    assert!(compiled.notices.is_empty());
}

/// A write tree grant includes read. Above a read deny the root itself turns
/// write-only and each unrestricted child is granted read-write, so the
/// denied subtree stays writable and is not readable.
#[test]
fn a_write_root_above_a_read_deny_keeps_the_denied_subtree_write_only() {
    let (_temp, root) = root();
    let data = root.join("data");
    write(&data.join("public.txt"), "PUBLIC");
    write(&data.join("private/key"), "SECRET");

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        read_denies: vec![data.join("private")],
        write: vec![data.clone()],
        ..Boundary::default()
    });

    assert_eq!(grant_of(&compiled, &data), Some(Grant::WriteOnlyTree));
    assert!(!grants_read(&compiled.grants, &data.join("private/key")));
    assert!(!grants_read(
        &compiled.grants,
        &data.join("private/created-later")
    ));
    assert!(writes(&compiled, &data.join("private/created-later")));
    assert!(grants_read(&compiled.grants, &data.join("public.txt")));
    assert!(writes(&compiled, &data.join("public.txt")));
    assert_eq!(compiled.notices, [Notice::WriteReadCarved { path: data }]);
}

#[test]
fn a_write_root_inside_a_read_deny_is_write_only() {
    let (_temp, root) = root();
    let inner = root.join("vault/inner");
    write(&inner.join("key"), "SECRET");

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        read_denies: vec![root.join("vault")],
        write: vec![inner.clone()],
        ..Boundary::default()
    });

    assert_eq!(grant_of(&compiled, &inner), Some(Grant::WriteOnlyTree));
    assert!(!grants_read(&compiled.grants, &inner.join("key")));
    assert!(writes(&compiled, &inner.join("key")));
}

/// The one write root inside a read deny that keeps its read: one at or
/// beneath a read root the boundary names strictly inside that deny.
#[test]
fn a_write_root_beneath_a_reallowed_read_root_is_read_write() {
    let (_temp, root) = root();
    let own = root.join("plugins/mine");
    write(&own.join("state/db"), "MINE");
    write(&root.join("plugins/other/db"), "OTHER");

    let compiled = compile(&Boundary {
        read: vec![own.clone()],
        read_denies: vec![root.join("plugins")],
        write: vec![own.join("state")],
        ..Boundary::default()
    });

    assert_eq!(
        grant_of(&compiled, &own.join("state")),
        Some(Grant::WriteTree)
    );
    assert!(grants_read(&compiled.grants, &own.join("state/db")));
    assert!(!grants_read(
        &compiled.grants,
        &root.join("plugins/other/db")
    ));
    assert!(compiled.notices.is_empty(), "{:?}", compiled.notices);
}

#[test]
fn a_carved_extra_write_grant_inside_a_nested_read_deny_is_write_only() {
    let (_temp, root) = root();
    let plugins = root.join("plugins");
    let mine = plugins.join("mine");
    let secret = mine.join("secret");
    let inner = secret.join("inner");
    let key = inner.join("key");
    let secret_file = secret.join("direct");
    let ok_dir = mine.join("ok");
    let ok_file = ok_dir.join("note");
    write(&key, "SECRET");
    write(&secret_file, "DIRECT");
    write(&ok_file, "OK");

    let compiled = Boundary {
        read: vec![mine],
        read_denies: vec![plugins, secret.clone()],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &[
            PathGrant::write_tree(secret.clone()),
            PathGrant::write_tree(inner.clone()),
            PathGrant::write_file(key.clone()),
            PathGrant::write_file(secret_file.clone()),
            PathGrant::write_tree(ok_dir.clone()),
            PathGrant::write_file(ok_file.clone()),
        ],
        uncarved: &[],
    })
    .expect("compile");

    assert_eq!(grant_of(&compiled, &secret), Some(Grant::WriteOnlyTree));
    assert_eq!(grant_of(&compiled, &inner), Some(Grant::WriteOnlyTree));
    assert_eq!(grant_of(&compiled, &key), Some(Grant::WriteOnlyFile));
    assert_eq!(
        grant_of(&compiled, &secret_file),
        Some(Grant::WriteOnlyFile)
    );
    assert_eq!(grant_of(&compiled, &ok_dir), Some(Grant::WriteTree));
    assert_eq!(grant_of(&compiled, &ok_file), Some(Grant::WriteFile));
    assert!(!grants_read(&compiled.grants, &key));
    assert!(!grants_read(&compiled.grants, &secret_file));
    assert!(!grants_read(
        &compiled.grants,
        &secret.join("created-later")
    ));
    assert!(!grants_read(&compiled.grants, &inner.join("created-later")));
    assert!(writes(&compiled, &key));
    assert!(writes(&compiled, &secret_file));
    assert!(writes(&compiled, &inner.join("created-later")));
    assert!(grants_read(&compiled.grants, &ok_file));
    assert!(writes(&compiled, &ok_file));
    assert!(compiled.notices.is_empty(), "{:?}", compiled.notices);
}

#[test]
fn a_write_root_inside_a_nested_read_deny_is_write_only_and_reports_a_notice() {
    let (_temp, root) = root();
    let plugins = root.join("plugins");
    let mine = plugins.join("mine");
    let secret = mine.join("secret");
    let inner = secret.join("inner");
    let key = inner.join("key");
    let ok_file = mine.join("ok.txt");
    write(&key, "SECRET");
    write(&ok_file, "OK");

    let compiled = compile(&Boundary {
        read: vec![mine],
        read_denies: vec![plugins, secret],
        write: vec![inner.clone()],
        ..Boundary::default()
    });

    assert_eq!(grant_of(&compiled, &inner), Some(Grant::WriteOnlyTree));
    assert!(!grants_read(&compiled.grants, &key));
    assert!(!grants_read(&compiled.grants, &inner.join("created-later")));
    assert!(writes(&compiled, &key));
    assert!(writes(&compiled, &inner.join("created-later")));
    assert!(grants_read(&compiled.grants, &ok_file));
    assert_eq!(compiled.notices, [Notice::WriteReadCarved { path: inner }]);
}

#[test]
fn a_write_grant_inside_a_nested_read_exclusion_is_write_only() {
    let (_temp, root) = root();
    let plugins = root.join("plugins");
    let mine = plugins.join("mine");
    let secret = mine.join("secret");
    let inner = secret.join("inner");
    let key = inner.join("key");
    let ok_dir = mine.join("ok");
    let ok_file = ok_dir.join("note");
    write(&key, "SECRET");
    write(&ok_file, "OK");

    let carved = Boundary {
        read: vec![mine.clone()],
        read_denies: vec![plugins.clone()],
        read_exclusions: vec![format!("{}/**", secret.display())],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &[
            PathGrant::write_tree(inner.clone()),
            PathGrant::write_file(key.clone()),
            PathGrant::write_tree(ok_dir.clone()),
            PathGrant::write_file(ok_file.clone()),
        ],
        uncarved: &[],
    })
    .expect("compile");

    assert_eq!(grant_of(&carved, &inner), Some(Grant::WriteOnlyTree));
    assert_eq!(grant_of(&carved, &key), Some(Grant::WriteOnlyFile));
    assert_eq!(grant_of(&carved, &ok_dir), Some(Grant::WriteTree));
    assert_eq!(grant_of(&carved, &ok_file), Some(Grant::WriteFile));
    assert!(!grants_read(&carved.grants, &key));
    assert!(writes(&carved, &key));
    assert!(grants_read(&carved.grants, &ok_file));
    assert!(carved.notices.is_empty(), "{:?}", carved.notices);

    let boundary_write = compile(&Boundary {
        read: vec![mine.clone()],
        read_denies: vec![plugins.clone()],
        read_exclusions: vec![format!("{}/**", secret.display())],
        write: vec![inner.clone()],
        ..Boundary::default()
    });

    assert_eq!(
        grant_of(&boundary_write, &inner),
        Some(Grant::WriteOnlyTree)
    );
    assert!(!grants_read(&boundary_write.grants, &key));
    assert!(writes(&boundary_write, &key));
    assert!(grants_read(&boundary_write.grants, &ok_file));
    assert_eq!(
        boundary_write.notices,
        [Notice::WriteReadCarved { path: inner }]
    );

    let excluded_root = compile(&Boundary {
        read: vec![mine],
        read_denies: vec![plugins.clone()],
        read_exclusions: vec![format!("{}/**", plugins.display())],
        write: vec![ok_dir.clone()],
        ..Boundary::default()
    });

    assert_eq!(
        grant_of(&excluded_root, &ok_dir),
        Some(Grant::WriteOnlyTree)
    );
    assert!(!grants_read(&excluded_root.grants, &ok_file));
    assert!(writes(&excluded_root, &ok_file));
    assert_eq!(
        excluded_root.notices,
        [Notice::WriteReadCarved { path: ok_dir }]
    );
}

#[test]
fn a_write_root_inside_a_reallowed_read_root_beneath_a_nested_deny_stays_read_write() {
    let (_temp, root) = root();
    let plugins = root.join("plugins");
    let mine = plugins.join("mine");
    let secret = mine.join("secret");
    let leaf = secret.join("ok");
    let leaf_state = leaf.join("state");
    let leaf_file = leaf_state.join("db");
    let hidden_key = secret.join("hidden/key");
    write(&leaf_file, "OK");
    write(&hidden_key, "SECRET");

    let compiled = compile(&Boundary {
        read: vec![mine, leaf],
        read_denies: vec![plugins, secret],
        write: vec![leaf_state.clone()],
        ..Boundary::default()
    });

    assert_eq!(grant_of(&compiled, &leaf_state), Some(Grant::WriteTree));
    assert!(grants_read(&compiled.grants, &leaf_file));
    assert!(writes(&compiled, &leaf_file));
    assert!(!grants_read(&compiled.grants, &hidden_key));
    assert!(compiled.notices.is_empty(), "{:?}", compiled.notices);
}

#[test]
fn a_write_file_is_granted_only_when_it_is_a_regular_file_under_that_name() {
    let (_temp, root) = root();
    let real = root.join("db.sqlite");
    write(&real, "DB");
    let link = root.join("link.sqlite");
    symlink(&real, &link).expect("symlink");
    let directory = root.join("dir.sqlite");
    std::fs::create_dir(&directory).expect("dir");
    let absent = root.join("absent.sqlite");

    let compiled = compile(&Boundary {
        write_files: vec![real.clone(), link, directory, absent.clone()],
        ..Boundary::default()
    });

    assert_eq!(compiled.grants, [PathGrant::write_file(real)]);
    assert!(!absent.exists(), "a write file is never created");
}

#[test]
fn a_write_file_at_a_read_deny_is_writable_and_not_readable() {
    let (_temp, root) = root();
    let key = root.join("secrets/key");
    write(&key, "SECRET");

    let compiled = compile(&Boundary {
        read: vec![root.clone()],
        read_denies: vec![root.join("secrets")],
        write_files: vec![key.clone()],
        ..Boundary::default()
    });

    assert_eq!(grant_of(&compiled, &key), Some(Grant::WriteOnlyFile));
    assert!(!grants_read(&compiled.grants, &key));
    assert_eq!(compiled.notices, [Notice::WriteReadCarved { path: key }]);
}

#[test]
fn a_dangling_link_standing_as_a_write_root_refuses_the_boundary() {
    let (_temp, root) = root();
    let dangling = root.join("dangling");
    symlink(root.join("nowhere"), &dangling).expect("symlink");

    let error = Boundary {
        write: vec![dangling],
        ..Boundary::default()
    }
    .grants(Extra::default())
    .expect_err("a link standing where a directory is granted must not be followed");

    assert!(matches!(error, Error::Link { .. }), "got {error:?}");
    assert!(error.to_string().contains("symbolic link"), "{error}");
}

/// A directory link inside a carved root is granted at its target, and only
/// when the target stays inside the root: a link must not carry a path
/// outside the root into the ruleset.
#[test]
fn a_link_inside_a_carved_root_is_granted_at_its_target_only_when_it_stays_inside() {
    let (_temp, root) = root();
    let tree = root.join("tree");
    write(&tree.join("real/file"), "IN");
    write(&tree.join("secrets/key"), "SECRET");
    write(&root.join("outside/file"), "OUT");
    symlink(tree.join("real"), tree.join("inside-link")).expect("symlink");
    symlink(root.join("outside"), tree.join("outside-link")).expect("symlink");
    symlink(".", tree.join("loop")).expect("symlink");

    let compiled = compile(&Boundary {
        read: vec![tree.clone()],
        read_denies: vec![tree.join("secrets")],
        ..Boundary::default()
    });

    let paths: BTreeSet<&Path> = compiled
        .grants
        .iter()
        .map(|grant| grant.path.as_path())
        .collect();
    assert_eq!(paths, BTreeSet::from([tree.join("real").as_path()]));
    assert!(!grants_read(&compiled.grants, &root.join("outside/file")));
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

#[test]
fn carve_out_resolves_its_root_and_denied_paths_itself() {
    let (_temp, root) = root();
    write(&root.join("tree/secret/key"), "TOKEN");
    write(&root.join("tree/plain"), "PLAIN");
    symlink(root.join("tree"), root.join("link")).expect("a link to the tree");
    let denied = BTreeSet::from([
        root.join("link/secret/key"),
        root.join("link/secret/not-there-yet"),
    ]);

    let grants = carve_out(&root.join("link"), &denied).expect("carve");

    assert!(!grants_read(&grants, &root.join("tree/secret/key")));
    assert!(!grants_read(
        &grants,
        &root.join("tree/secret/not-there-yet")
    ));
    assert!(grants_read(&grants, &root.join("tree/plain")));
    assert!(grants.contains(&PathGrant::list_only(root.join("tree"))));
}

#[test]
fn carve_out_refuses_a_root_that_does_not_resolve_and_a_relative_path() {
    let (_temp, root) = root();
    let absent = root.join("absent");

    let unresolved = carve_out(&absent, &BTreeSet::new());
    assert!(
        matches!(&unresolved, Err(Error::Unresolved { path, .. }) if *path == absent),
        "{unresolved:?}"
    );
    let relative = BTreeSet::from([PathBuf::from("private")]);
    for refused in [
        carve_out(Path::new("tree"), &BTreeSet::new()),
        carve_out(&root, &relative),
    ] {
        assert!(
            matches!(refused, Err(Error::Relative { .. })),
            "{refused:?}"
        );
    }
}

/// A relative deny or exclusion matches no physical path, so it would be
/// dropped without a word, and a rule with no `/` before its wildcard has no
/// search root at all. Each is refused, with the path named.
#[test]
fn a_relative_path_anywhere_in_a_boundary_is_refused() {
    let (_temp, root) = root();
    let relative = PathBuf::from("private");
    let cases = [
        (
            "read root",
            Boundary {
                read: vec![relative.clone()],
                ..Boundary::default()
            },
        ),
        (
            "read deny",
            Boundary {
                read: vec![root.clone()],
                read_denies: vec![relative.clone()],
                ..Boundary::default()
            },
        ),
        (
            "write root",
            Boundary {
                write: vec![relative.clone()],
                ..Boundary::default()
            },
        ),
        (
            "write file",
            Boundary {
                write_files: vec![relative.clone()],
                ..Boundary::default()
            },
        ),
    ];
    for (what, boundary) in cases {
        let error = boundary
            .grants(Extra::default())
            .expect_err("a relative path must be refused");
        assert!(
            matches!(&error, Error::Relative { what: named, path }
                if *named == what && *path == relative),
            "{what}: got {error:?}"
        );
        assert_eq!(error.kind(), cw_base::Kind::Refused);
    }

    for rule in ["*.env", "**/.env", "\u{e9}*.env", "private/*.env", ".env"] {
        let error = Boundary {
            read: vec![root.clone()],
            read_exclusions: vec![rule.to_owned()],
            ..Boundary::default()
        }
        .grants(Extra::default())
        .expect_err("a relative exclusion must be refused");
        assert!(
            matches!(&error, Error::Relative { what: "read exclusion", path }
                if path == Path::new(rule)),
            "{rule}: got {error:?}"
        );
    }

    let grant = [PathGrant::read_tree(relative.clone())];
    for extra in [
        Extra {
            carved: &grant,
            uncarved: &[],
        },
        Extra {
            carved: &[],
            uncarved: &grant,
        },
    ] {
        let error = Boundary::default()
            .grants(extra)
            .expect_err("a relative extra grant must be refused");
        assert!(
            matches!(&error, Error::Relative { what: "extra grant", path } if *path == relative),
            "got {error:?}"
        );
    }
}

/// The refusal comes before any write root is created.
#[test]
fn a_relative_path_is_refused_before_a_write_root_is_created() {
    let (_temp, root) = root();
    let state = root.join("state");

    let error = Boundary {
        read_denies: vec![PathBuf::from("private")],
        write: vec![state.clone()],
        ..Boundary::default()
    }
    .grants(Extra::default())
    .expect_err("a relative deny must be refused");

    assert!(matches!(error, Error::Relative { .. }), "got {error:?}");
    assert!(!state.exists(), "nothing is created by a refused boundary");
}
