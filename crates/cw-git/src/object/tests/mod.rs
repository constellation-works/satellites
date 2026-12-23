//! Properties of the parsers of Git's replies.

use proptest::collection::vec;
use proptest::sample::select;
use proptest::strategy::{Just, Strategy};
use proptest::{prop_assert, prop_assert_eq, prop_oneof};

use super::{batch_blobs, commit_id, listing, single_entry};
use crate::property::check;
use crate::{Entry, EntryKind, Error, ObjectId};

// The pieces of well-formed replies, so mixtures of them reach past the first
// field of each parser.
const FRAGMENTS: [&[u8]; 20] = [
    b"100644",
    b"100755",
    b"120000",
    b"160000",
    b"040000",
    b"blob",
    b"tree",
    b"commit",
    b"missing",
    b"BAD",
    b"-",
    b"0",
    b"3",
    b"18446744073709551615",
    b" ",
    b"\t",
    b"\n",
    b"\0",
    b"docs/",
    b"\xff",
];

fn object_id() -> impl Strategy<Value = ObjectId> {
    prop_oneof!["[0-9a-f]{40}", "[0-9a-f]{64}"]
        .prop_filter_map("a full id", |id: String| ObjectId::parse(&id))
}

/// Arbitrary bytes, alone or mixed with `id` and the reply fragments.
fn reply(id: &ObjectId) -> impl Strategy<Value = Vec<u8>> + use<> {
    let piece = prop_oneof![
        4 => select(&FRAGMENTS[..]).prop_map(<[u8]>::to_vec),
        2 => Just(id.as_str().as_bytes().to_vec()),
        1 => vec(proptest::num::u8::ANY, 0..8),
    ];
    prop_oneof![
        vec(proptest::num::u8::ANY, 0..256),
        vec(piece, 0..24).prop_map(|pieces| pieces.concat()),
    ]
}

/// A name Git can print in a `-z` record: any bytes but NUL.
fn name() -> impl Strategy<Value = Vec<u8>> {
    vec(
        prop_oneof![select(&b"\n\t\r \"\\/.-:*"[..]), 1_u8..=u8::MAX,],
        1..24,
    )
}

/// An entry and its `ls-tree --long` record for the path `name`.
fn record() -> impl Strategy<Value = (Entry, String)> {
    let mode = select(vec![
        ("100644", "blob", EntryKind::File),
        ("100755", "blob", EntryKind::Executable),
        ("120000", "blob", EntryKind::Link),
        ("160000", "commit", EntryKind::Submodule),
    ]);
    (mode, object_id(), proptest::num::u64::ANY, name()).prop_map(
        |((mode, object_type, kind), object, size, path)| {
            let size = (kind != EntryKind::Submodule).then_some(size);
            let shown = size.map_or_else(|| "-".to_owned(), |size| size.to_string());
            // Git pads the size to seven columns.
            let meta = format!("{mode} {object_type} {object} {shown:>7}\t");
            let entry = Entry {
                path,
                kind,
                object,
                size,
            };
            (entry, meta)
        },
    )
}

fn line(meta: &str, path: &[u8]) -> Vec<u8> {
    [meta.as_bytes(), path, b"\0"].concat()
}

#[test]
fn every_reply_parser_answers_arbitrary_bytes() {
    let input = object_id().prop_flat_map(|id| (reply(&id), Just(id), proptest::num::u64::ANY));
    check(&input, |(bytes, id, limit)| {
        let _ = commit_id(&bytes);
        let _ = listing(&bytes, "", "");
        let _ = listing(&bytes, "docs", "docs/");
        let _ = single_entry(&bytes, "docs", "docs");
        let _ = single_entry(&bytes, "docs/", "docs");
        let _ = batch_blobs(&bytes, &[], limit);
        let _ = batch_blobs(&bytes, std::slice::from_ref(&id), limit);
        let _ = batch_blobs(&bytes, &[id.clone(), id], limit);
        Ok(())
    });
}

#[test]
fn a_commit_reply_is_read_back() {
    check(&object_id(), |id| {
        prop_assert_eq!(commit_id(format!("{id}\n").as_bytes()), Some(id));
        Ok(())
    });
}

#[test]
fn a_listing_is_read_back_exactly() {
    check(&vec(record(), 0..8), |records| {
        for (prefix, dir) in [("", ""), ("docs", "docs/")] {
            let mut bytes = Vec::new();
            for (entry, meta) in &records {
                let mut path = prefix.as_bytes().to_vec();
                if !prefix.is_empty() {
                    path.push(b'/');
                }
                path.extend_from_slice(&entry.path);
                bytes.extend(line(meta, &path));
            }
            let expected: Vec<_> = records.iter().map(|(entry, _)| entry.clone()).collect();
            let read = listing(&bytes, prefix, dir);
            prop_assert!(matches!(&read, Ok(read) if *read == expected), "{read:?}");
        }
        Ok(())
    });
}

#[test]
fn a_single_entry_is_read_back_exactly() {
    check(&(record(), "[^\0]{1,24}"), |((mut entry, meta), path)| {
        entry.path = path.clone().into_bytes();
        let read = single_entry(&line(&meta, &entry.path), &path, &path);
        prop_assert!(
            matches!(&read, Ok(Some(read)) if *read == entry),
            "{read:?}"
        );
        Ok(())
    });
}

#[test]
fn a_reply_naming_another_path_is_unreadable() {
    check(&record(), |(mut entry, meta)| {
        entry.path.push(b'x');
        let read = single_entry(&line(&meta, &entry.path), "path", "path");
        prop_assert!(
            matches!(read, Err(Error::Unreadable { call: "ls-tree" })),
            "{read:?}"
        );
        Ok(())
    });
}

#[test]
fn a_blob_batch_is_read_back_exactly() {
    let blob = (object_id(), vec(proptest::num::u8::ANY, 0..64));
    check(&vec(blob, 0..8), |blobs| {
        let mut bytes = Vec::new();
        for (id, body) in &blobs {
            bytes.extend(format!("{id} blob {}\n", body.len()).into_bytes());
            bytes.extend_from_slice(body);
            bytes.push(b'\n');
        }
        let (ids, bodies): (Vec<_>, Vec<_>) = blobs.into_iter().unzip();
        let total = bodies.iter().map(Vec::len).sum::<usize>();
        let limit = u64::try_from(total).unwrap_or(u64::MAX);
        let read = batch_blobs(&bytes, &ids, limit);
        prop_assert!(matches!(&read, Ok(read) if *read == bodies), "{read:?}");
        Ok(())
    });
}
