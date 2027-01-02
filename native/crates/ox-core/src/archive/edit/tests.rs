// SPDX-License-Identifier: AGPL-3.0-only
//! Tests of editing archives in place, on archives in temporary folders.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;
use crate::archive::path_set::tests::{member, some_names};
use crate::archive::source::open_archive;
use crate::archive::{CompressionRequest, GioArchiveOpener, ZipCompressor};
use crate::location::file_uri;

/// A folder `Photos` with two files, and a file beside it.
fn sources(root: &Path) -> Vec<String> {
    let items = root.join("items");
    let photos = items.join("Photos");
    fs::create_dir_all(&photos).unwrap();
    fs::write(photos.join("a.jpg"), b"first picture").unwrap();
    fs::write(photos.join("b.jpg"), b"second picture ".repeat(200)).unwrap();
    fs::write(items.join("notes.txt"), b"notes").unwrap();
    vec![file_uri(&photos), file_uri(&items.join("notes.txt"))]
}

/// A new archive `name` in `root` holding [`sources`].
fn archive(root: &Path, name: &str) -> PathBuf {
    let uris = sources(root);
    ZipCompressor::new()
        .compress(
            &CompressionRequest {
                uris,
                destination_uri: file_uri(root),
                archive_name: name.to_owned(),
            },
            &Cancellation::new(),
        )
        .expect("the archive is created");
    let path = root.join(name);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    path
}

/// Every member of the archive at `path`: a folder's name maps to
/// nothing, a file's to its data.
fn contents(path: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let opener: Arc<dyn ArchiveOpener> = Arc::new(GioArchiveOpener);
    let mut archive = open_archive(&opener, &file_uri(path), &Cancellation::new()).expect("opens");
    let members = archive.members().to_vec();
    let mut found = BTreeMap::new();
    for (index, member) in members.iter().enumerate() {
        if member.is_directory() {
            found.insert(member.name.clone(), None);
            continue;
        }
        let mut data = archive.open_member(index, None).expect("member opens");
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let count = data.read_chunk(&mut buffer).expect("member reads");
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..count]);
        }
        found.insert(member.name.clone(), Some(bytes));
    }
    found
}

/// Applies `edit` to the archive at `path`.
fn edit(path: &Path, edit: &ArchiveEdit) -> Result<EditedArchive, ArchiveError> {
    ArchiveEditor::new().edit(&file_uri(path), edit, &Cancellation::new())
}

/// The staging files left in `folder`.
fn staging_files(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(STAGING_PREFIX))
        .collect()
}

/// parity: ARC-030
#[test]
fn adding_creating_renaming_and_removing_round_trip_in_every_format() {
    for name in [
        "Bundle.zip",
        "Bundle.tar.gz",
        "Bundle.tar.xz",
        "Bundle.tar.bz2",
        "Bundle.tar",
        "Bundle.7z",
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = archive(root.path(), name);
        let extra = root.path().join("extra.txt");
        fs::write(&extra, b"added later").unwrap();

        let created = edit(
            &path,
            &ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "New folder".to_owned(),
            },
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(created.changed, ["New folder/"], "{name}");
        let added = edit(
            &path,
            &ArchiveEdit::AddItems {
                uris: vec![file_uri(&extra)],
                folder: "Photos/".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(added.changed, ["Photos/extra.txt"], "{name}");
        edit(
            &path,
            &ArchiveEdit::RenameMember {
                member: "Photos/a.jpg".to_owned(),
                new_name: "c.jpg".to_owned(),
            },
        )
        .unwrap();
        let renamed = edit(
            &path,
            &ArchiveEdit::RenameMember {
                member: "Photos/".to_owned(),
                new_name: "Pictures".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(renamed.changed, ["Pictures/"], "{name}");
        edit(
            &path,
            &ArchiveEdit::DeleteMembers {
                members: vec!["notes.txt".to_owned()],
            },
        )
        .unwrap();

        let expected: BTreeMap<String, Option<Vec<u8>>> = [
            ("New folder/".to_owned(), None),
            ("Pictures/".to_owned(), None),
            ("Pictures/b.jpg".to_owned(), Some(b"second picture ".repeat(200))),
            ("Pictures/c.jpg".to_owned(), Some(b"first picture".to_vec())),
            ("Pictures/extra.txt".to_owned(), Some(b"added later".to_vec())),
        ]
        .into_iter()
        .collect();
        assert_eq!(contents(&path), expected, "{name}");
        assert!(staging_files(root.path()).is_empty(), "{name}");
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "{name} keeps its permissions");
    }
}

/// parity: ARC-030
#[test]
fn members_a_zip_keeps_are_copied_byte_for_byte() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "Bundle.zip");
    let raw = |path: &Path, wanted: &str| {
        let opener: Arc<dyn ArchiveOpener> = Arc::new(GioArchiveOpener);
        let OpenedArchive::Zip(mut zip) =
            open_archive(&opener, &file_uri(path), &Cancellation::new()).unwrap()
        else {
            panic!("a ZIP");
        };
        let index = zip
            .members()
            .iter()
            .position(|member| member.name == wanted)
            .unwrap();
        let member = zip.members()[index].clone();
        let mut bytes = Vec::new();
        zip.open_raw(index).unwrap().read_to_end(&mut bytes).unwrap();
        (member.crc32, member.method, member.modified, bytes)
    };
    let before = raw(&path, "Photos/b.jpg");

    edit(
        &path,
        &ArchiveEdit::DeleteMembers {
            members: vec!["notes.txt".to_owned()],
        },
    )
    .unwrap();
    edit(
        &path,
        &ArchiveEdit::RenameMember {
            member: "Photos/b.jpg".to_owned(),
            new_name: "kept.jpg".to_owned(),
        },
    )
    .unwrap();

    let after = raw(&path, "Photos/kept.jpg");
    assert_eq!(before, after);
    assert_eq!(after.1, CompressionMethod::Deflated);
}

/// The comment a ZIP itself has (`zip -z`) stays, byte for byte, whatever
/// is changed in the ZIP, also one that is not UTF-8 or as long as the
/// field allows.
///
/// parity: ARC-030
#[test]
fn a_zips_own_comment_is_kept_by_every_edit() {
    let longest = vec![b'x'; 65_535];
    let comments: [&[u8]; 4] = [b"", b"Scanned in 2019", b"Caf\xe9\r\nline two\0", &longest];
    for comment in comments {
        let root = tempfile::tempdir().unwrap();
        let path = archive(root.path(), "Bundle.zip");
        let mut bytes = fs::read(&path).unwrap();
        let length = u16::try_from(comment.len()).unwrap();
        let length_at = bytes.len() - 2;
        bytes[length_at..].copy_from_slice(&length.to_le_bytes());
        bytes.extend_from_slice(comment);
        fs::write(&path, &bytes).unwrap();
        let added = root.path().join("added.txt");
        fs::write(&added, b"added").unwrap();
        let edits = [
            ArchiveEdit::AddItems {
                uris: vec![file_uri(&added)],
                folder: String::new(),
            },
            ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "New folder".to_owned(),
            },
            ArchiveEdit::RenameMember {
                member: "notes.txt".to_owned(),
                new_name: "renamed.txt".to_owned(),
            },
            ArchiveEdit::DeleteMembers {
                members: vec!["renamed.txt".to_owned()],
            },
        ];
        for change in edits {
            edit(&path, &change).unwrap();
            let bytes = fs::read(&path).unwrap();
            let (rest, kept) = bytes.split_at(bytes.len() - comment.len());
            assert_eq!(kept, comment, "{change:?}");
            assert!(rest.ends_with(&length.to_le_bytes()), "{change:?}");
        }
        let names: Vec<String> = contents(&path).into_keys().collect();
        assert!(names.contains(&"added.txt".to_owned()), "{names:?}");
        assert!(!names.contains(&"renamed.txt".to_owned()), "{names:?}");
    }
}

/// parity: ARC-030
#[test]
fn an_archive_another_program_changes_meanwhile_is_never_overwritten() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "Bundle.zip");
    let target = path.clone();
    let changed = Arc::new(Mutex::new(false));
    let seen = Arc::clone(&changed);
    // Another program appends to the archive while the edit writes.
    let mut editor = ArchiveEditor::new().with_progress(move |report| {
        let mut done = seen.lock().unwrap();
        if report.bytes.is_some() && !*done {
            *done = true;
            let mut bytes = fs::read(&target).unwrap();
            bytes.extend_from_slice(b"appended by another program");
            fs::write(&target, bytes).unwrap();
        }
    });
    let changed_by_them = {
        let before = fs::read(&path).unwrap();
        let result = editor.edit(
            &file_uri(&path),
            &ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "Later".to_owned(),
            },
            &Cancellation::new(),
        );
        (before, result)
    };

    assert!(*changed.lock().unwrap());
    assert_eq!(changed_by_them.1, Err(ArchiveError::ArchiveChangedDuringEdit));
    let mut expected = changed_by_them.0;
    expected.extend_from_slice(b"appended by another program");
    assert_eq!(fs::read(&path).unwrap(), expected, "their change stays");
    assert!(staging_files(root.path()).is_empty());
}

/// parity: ARC-030
#[test]
fn cancelling_leaves_the_archive_and_no_staging_file() {
    for name in ["Bundle.zip", "Bundle.tar.xz", "Bundle.7z"] {
        let root = tempfile::tempdir().unwrap();
        let path = archive(root.path(), name);
        let before = fs::read(&path).unwrap();
        let cancel = Cancellation::new();
        let stop = cancel.clone();
        let mut editor = ArchiveEditor::new().with_progress(move |report| {
            if report.bytes.is_some() {
                stop.cancel();
            }
        });

        let result = editor.edit(
            &file_uri(&path),
            &ArchiveEdit::DeleteMembers {
                members: vec!["notes.txt".to_owned()],
            },
            &cancel,
        );

        assert_eq!(result, Err(ArchiveError::Cancelled), "{name}");
        assert_eq!(fs::read(&path).unwrap(), before, "{name}");
        assert!(staging_files(root.path()).is_empty(), "{name}");
    }
}

/// parity: ARC-030
#[test]
fn encrypted_rar_iso_and_remote_archives_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "Secret.zip");
    // Mark every member encrypted in the central directory.
    let mut bytes = fs::read(&path).unwrap();
    let signature = 0x0201_4b50u32.to_le_bytes();
    let mut position = 0;
    while let Some(found) = bytes[position..]
        .windows(4)
        .position(|window| window == signature)
    {
        let at = position + found;
        bytes[at + 8] |= 1;
        position = at + 4;
    }
    fs::write(&path, &bytes).unwrap();
    let new_folder = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "More".to_owned(),
    };

    assert_eq!(edit(&path, &new_folder), Err(ArchiveError::EditEncrypted));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    for name in ["Disc.iso", "Music.rar", "Logs.tar.zst"] {
        let other = root.path().join(name);
        fs::write(&other, b"not changed").unwrap();
        assert!(!can_edit_archive(&file_uri(&other)), "{name}");
        assert_eq!(
            edit(&other, &new_folder),
            Err(ArchiveError::EditNotSupported),
            "{name}"
        );
        assert_eq!(fs::read(&other).unwrap(), b"not changed");
    }
    let read_only = archive(root.path(), "Bundle.tar.gz");
    assert!(can_edit_archive(&file_uri(&read_only)));
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(!can_edit_archive(&file_uri(&read_only)));
    assert_eq!(edit(&read_only, &new_folder), Err(ArchiveError::ArchiveReadOnly));
    assert!(!can_edit_archive("smb://server/share/Bundle.zip"));
    assert!(staging_files(root.path()).is_empty());
}

/// parity: ARC-030
#[test]
fn names_already_taken_are_refused_and_nothing_is_written() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "Bundle.zip");
    let before = fs::read(&path).unwrap();
    let notes = root.path().join("notes.txt");
    fs::write(&notes, b"other notes").unwrap();
    let taken = |name: &str| {
        Err(ArchiveError::MemberExists {
            name: name.to_owned(),
        })
    };

    let added = ArchiveEdit::AddItems {
        uris: vec![file_uri(&notes)],
        folder: String::new(),
    };
    assert_eq!(edit(&path, &added), taken("notes.txt"));
    let renamed = ArchiveEdit::RenameMember {
        member: "notes.txt".to_owned(),
        new_name: "Photos".to_owned(),
    };
    assert_eq!(edit(&path, &renamed), taken("Photos"));
    let created = ArchiveEdit::CreateFolder {
        folder: "Photos/".to_owned(),
        name: "a.jpg".to_owned(),
    };
    assert_eq!(edit(&path, &created), taken("a.jpg"));
    let missing = ArchiveEdit::DeleteMembers {
        members: vec!["gone.txt".to_owned()],
    };
    assert_eq!(edit(&path, &missing), Err(ArchiveError::MemberMissing));
    let unchanged = ArchiveEdit::RenameMember {
        member: "notes.txt".to_owned(),
        new_name: "notes.txt".to_owned(),
    };
    assert_eq!(edit(&path, &unchanged).unwrap().changed, ["notes.txt"]);

    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(staging_files(root.path()).is_empty());
}

/// parity: ARC-030
#[test]
fn removing_a_folders_last_item_keeps_the_folder() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "Bundle.tar.gz");

    edit(
        &path,
        &ArchiveEdit::DeleteMembers {
            members: vec!["Photos/a.jpg".to_owned(), "Photos/b.jpg".to_owned()],
        },
    )
    .unwrap();

    let names: Vec<String> = contents(&path).into_keys().collect();
    assert_eq!(names, ["Photos/", "notes.txt"]);
}

/// parity: ARC-030
#[test]
fn a_tars_links_are_kept_and_its_special_files_refuse_the_edit() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Links.tar");
    let mut writer = TarWriter::plain(Vec::new());
    let owner = crate::archive::tar::TarOwner {
        uid: 1000,
        gid: 100,
        uname: "ana".to_owned(),
        gname: "users".to_owned(),
    };
    writer.set_owner(Some(owner.clone()));
    writer
        .add_file(
            "a.txt",
            (1_700_000_000, 0o4750),
            1,
            &mut &b"a"[..],
            &Cancellation::new(),
            &mut |_| {},
        )
        .unwrap();
    writer.add_link("to-a", "a.txt", 1_700_000_001, 0o777).unwrap();
    fs::write(&path, writer.finish().unwrap()).unwrap();

    edit(
        &path,
        &ArchiveEdit::CreateFolder {
            folder: String::new(),
            name: "Docs".to_owned(),
        },
    )
    .unwrap();

    let opener: Arc<dyn ArchiveOpener> = Arc::new(GioArchiveOpener);
    let OpenedArchive::Tar(tar) = open_archive(&opener, &file_uri(&path), &Cancellation::new()).unwrap()
    else {
        panic!("a TAR");
    };
    let names: Vec<&str> = tar.members().iter().map(|member| member.name.as_str()).collect();
    assert_eq!(names, ["a.txt", "to-a", "Docs/"]);
    assert_eq!(tar.link_targets().get(&1).map(String::as_str), Some("a.txt"));
    assert_eq!(tar.modified_seconds(0), 1_700_000_000, "the exact time stays");
    assert_eq!(
        (tar.members()[0].external_attributes >> 16) & 0o7777,
        0o4750,
        "setuid stays"
    );
    assert_eq!(tar.owner(0), Some(&owner), "the owner stays");
    assert_eq!(tar.owner(2).map(|new| new.uid), Some(0), "a new folder is root's");

    let special = root.path().join("Device.tar");
    fs::write(
        &special,
        crate::archive::tar::tests::tar_of(&[("tty", b'3', b"")]),
    )
    .unwrap();
    let before = fs::read(&special).unwrap();
    assert_eq!(
        edit(
            &special,
            &ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "Docs".to_owned(),
            },
        ),
        Err(ArchiveError::EditWouldLoseItems)
    );
    assert_eq!(fs::read(&special).unwrap(), before);

    // A pax sparse file stores a map and data regions, not the file.
    let sparse = root.path().join("Sparse.tar");
    let pax: &[u8] = b"22 GNU.sparse.major=1\n";
    let entries: [(&str, u8, &[u8]); 2] = [
        ("PaxHeader", b'x', pax),
        ("GNUSparseFile.0/disk.img", b'0', b"map"),
    ];
    fs::write(&sparse, crate::archive::tar::tests::tar_of(&entries)).unwrap();
    let before = fs::read(&sparse).unwrap();
    assert_eq!(
        edit(
            &sparse,
            &ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "Docs".to_owned(),
            },
        ),
        Err(ArchiveError::EditWouldLoseItems)
    );
    assert_eq!(fs::read(&sparse).unwrap(), before);
}

/// parity: ARC-030
#[test]
fn a_windows_made_zips_kept_members_keep_their_attributes() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "Bundle.zip");
    // Made on MS-DOS/Windows (host 0, version 2.0), with only the DOS
    // archive bit in the external attributes, as Windows writes them.
    let mut bytes = fs::read(&path).unwrap();
    let signature = 0x0201_4b50u32.to_le_bytes();
    let mut position = 0;
    while let Some(found) = bytes[position..]
        .windows(4)
        .position(|window| window == signature)
    {
        let at = position + found;
        bytes[at + 4..at + 6].copy_from_slice(&20u16.to_le_bytes());
        bytes[at + 38..at + 42].copy_from_slice(&0x20u32.to_le_bytes());
        position = at + 4;
    }
    fs::write(&path, &bytes).unwrap();

    edit(
        &path,
        &ArchiveEdit::CreateFolder {
            folder: String::new(),
            name: "Later".to_owned(),
        },
    )
    .unwrap();

    let opener: Arc<dyn ArchiveOpener> = Arc::new(GioArchiveOpener);
    let archive = open_archive(&opener, &file_uri(&path), &Cancellation::new()).unwrap();
    for member in archive.members() {
        if member.name == "Later/" {
            assert_eq!(member.version_made_by >> 8, 3, "a new folder is made on Unix");
        } else {
            assert_eq!(
                (member.version_made_by, member.external_attributes),
                (20, 0x20),
                "{} is still read as a Windows member",
                member.name
            );
        }
    }
    assert_eq!(contents(&path).len(), 5);
}

/// Moving inside an archive is one rewrite in every format: each item is
/// at its new place, with its data, and nowhere else, and a folder it
/// leaves empty stays.
///
/// parity: ARC-030
#[test]
fn moving_members_puts_them_in_the_other_folder_only() {
    for name in ["Bundle.zip", "Bundle.tar.gz", "Bundle.7z"] {
        let root = tempfile::tempdir().unwrap();
        let path = archive(root.path(), name);
        let move_to = |members: &[&str], folder: &str| {
            let members = members.iter().map(|member| (*member).to_owned()).collect();
            let folder = folder.to_owned();
            edit(&path, &ArchiveEdit::MoveMembers { members, folder })
        };
        let before = contents(&path);

        let moved = move_to(&["notes.txt"], "Photos/").expect("moved in");
        assert_eq!(moved.changed, ["Photos/notes.txt"], "{name}");
        let now = contents(&path);
        assert_eq!(now["Photos/notes.txt"], before["notes.txt"], "{name}");
        assert!(!now.contains_key("notes.txt"), "{name}");
        assert_eq!(now.len(), before.len(), "{name}");

        let moved = move_to(&["Photos/a.jpg", "Photos/b.jpg", "Photos/notes.txt"], "").expect("moved out");
        assert_eq!(moved.changed, ["a.jpg", "b.jpg", "notes.txt"], "{name}");
        let now = contents(&path);
        assert_eq!(now["b.jpg"], before["Photos/b.jpg"], "{name}");
        assert_eq!(now["Photos/"], None, "{name}: the emptied folder stays");
        assert_eq!(now.len(), 4, "{name}: {now:?}");

        // A folder goes with everything in it.
        move_to(&["b.jpg"], "Photos/").expect("moved back");
        edit(
            &path,
            &ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "Trip".to_owned(),
            },
        )
        .expect("a folder");
        move_to(&["Photos/"], "Trip/").expect("the folder moved");
        let now = contents(&path);
        assert_eq!(now["Trip/Photos/b.jpg"], before["Photos/b.jpg"], "{name}");
        assert!(!now.keys().any(|member| member.starts_with("Photos")), "{name}");
    }
}

/// A move that would replace something, put a folder into itself or name an
/// item that is gone changes nothing, and one to the folder the items are in
/// writes nothing.
///
/// parity: ARC-030
#[test]
fn a_move_never_replaces_and_never_goes_into_itself() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "Bundle.zip");
    fs::write(root.path().join("items/notes.txt"), b"other notes").unwrap();
    edit(
        &path,
        &ArchiveEdit::AddItems {
            uris: vec![file_uri(&root.path().join("items/notes.txt"))],
            folder: "Photos/".to_owned(),
        },
    )
    .expect("another file of that name");
    let before = fs::read(&path).unwrap();
    let move_to = |member: &str, folder: &str| {
        let (members, folder) = (vec![member.to_owned()], folder.to_owned());
        edit(&path, &ArchiveEdit::MoveMembers { members, folder })
    };

    assert!(matches!(
        move_to("notes.txt", "Photos/"),
        Err(ArchiveError::MemberExists { name }) if name == "notes.txt"
    ));
    for inside in ["Photos/", "Photos/Deeper/"] {
        assert!(matches!(
            move_to("Photos/", inside),
            Err(ArchiveError::MoveIntoItself)
        ));
    }
    assert!(matches!(
        move_to("gone.txt", "Photos/"),
        Err(ArchiveError::MemberMissing)
    ));
    let stayed = move_to("notes.txt", "").expect("nothing to do");
    assert!(stayed.changed.is_empty());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(staging_files(root.path()), Vec::<String>::new());
}

/// The check before cut items leave their archive: every file is there with
/// the same bytes, or the answer is no.
///
/// parity: ARC-030
#[test]
fn an_archive_holds_only_what_is_in_it_byte_for_byte() {
    for name in ["Bundle.zip", "Bundle.tar.gz", "Bundle.7z"] {
        let root = tempfile::tempdir().unwrap();
        let path = archive(root.path(), name);
        let uri = file_uri(&path);
        let (photos, notes) = (
            root.path().join("items/Photos"),
            root.path().join("items/notes.txt"),
        );
        let both = [photos.clone(), notes.clone()];
        assert!(archive_holds(&uri, "", &both), "{name}");
        assert!(!archive_holds(&uri, "Photos/", &both), "{name}: another folder");
        assert!(!archive_holds(&uri, "", &[]), "{name}: nothing to compare");

        fs::write(&notes, b"Notes").unwrap();
        assert!(!archive_holds(&uri, "", &both), "{name}: as long, other bytes");
        fs::write(&notes, b"notes and more").unwrap();
        assert!(!archive_holds(&uri, "", &both), "{name}: longer");
        fs::write(&notes, b"notes").unwrap();
        fs::write(photos.join("c.jpg"), b"").unwrap();
        assert!(!archive_holds(&uri, "", &both), "{name}: one missing in a folder");
        fs::remove_file(photos.join("c.jpg")).unwrap();
        std::os::unix::fs::symlink("a.jpg", photos.join("link")).unwrap();
        assert!(!archive_holds(&uri, "", &both), "{name}: a link");
        fs::remove_file(photos.join("link")).unwrap();
        assert!(archive_holds(&uri, "", &both), "{name}");
        fs::remove_file(&path).unwrap();
        assert!(!archive_holds(&uri, "", &both), "{name}: gone");
    }
}

/// Runs a Python `script` with `path` as its argument, to write archives
/// this app does not write.
fn python(script: &str, path: &Path) {
    let done = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(path)
        .status()
        .expect("Python 3 is required to write reference archives");
    assert!(done.success());
}

/// Names in an old encoding, as older Windows programs write them, stay
/// byte for byte when something else in the ZIP changes, and when a folder
/// above them is renamed; a new name is written as UTF-8.
///
/// parity: ARC-030
#[test]
fn a_zips_names_in_an_old_encoding_keep_their_bytes() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("old.zip");
    // `caf\xe9.txt` in Latin-1 and `\x83e.txt`, Shift JIS, both unmarked.
    python(
        "import sys, zipfile\n\
         class Old(zipfile.ZipInfo):\n\
         \x20   def _encodeFilenameFlags(self): return self.filename.encode('latin-1'), 0\n\
         with zipfile.ZipFile(sys.argv[1], 'w') as archive:\n\
         \x20   for name in ('caf\\xe9.txt', 'Docs/\\x83e.txt', 'plain.txt'): archive.writestr(Old(name), b'text')\n",
        &path,
    );
    let raw_names = || -> Vec<(Vec<u8>, bool)> {
        let bytes = fs::read(&path).unwrap();
        let number = |at: usize| usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
        (0..bytes.len() - 46)
            .filter(|&at| bytes[at..].starts_with(b"PK\x01\x02"))
            .map(|at| {
                (
                    bytes[at + 46..at + 46 + number(at + 28)].to_vec(),
                    number(at + 8) & 0x800 != 0,
                )
            })
            .collect()
    };
    let edit = |edit: ArchiveEdit| {
        ArchiveEditor::new()
            .edit(&file_uri(&path), &edit, &Cancellation::new())
            .unwrap()
    };

    edit(ArchiveEdit::DeleteMembers {
        members: vec!["plain.txt".to_owned()],
    });
    edit(ArchiveEdit::RenameMember {
        member: "Docs/".to_owned(),
        new_name: "Texts".to_owned(),
    });

    let old = [
        (b"caf\xe9.txt".to_vec(), false),
        (b"Texts/\x83e.txt".to_vec(), false),
    ];
    assert_eq!(raw_names(), old);
    // The reader shows the unmarked byte 0xe9 as code page 437 has it.
    edit(ArchiveEdit::RenameMember {
        member: "cafΘ.txt".to_owned(),
        new_name: "café.txt".to_owned(),
    });
    assert_eq!(raw_names()[0], ("café.txt".as_bytes().to_vec(), true));
}

/// A TAR's names that are not UTF-8 cannot be written back, so the archive
/// is refused and stays as it is, instead of losing the names.
///
/// parity: ARC-030
#[test]
fn a_tar_with_names_that_are_not_utf8_is_not_changed() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("old.tar");
    python(
        "import io, sys, tarfile\n\
         with tarfile.open(sys.argv[1], 'w', format=tarfile.GNU_FORMAT, encoding='latin-1') as archive:\n\
         \x20   member = tarfile.TarInfo('caf\\xe9.txt'); member.size = 4\n\
         \x20   archive.addfile(member, io.BytesIO(b'text'))\n",
        &path,
    );
    let before = fs::read(&path).unwrap();
    let edit = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "New folder".to_owned(),
    };

    let refused = ArchiveEditor::new().edit(&file_uri(&path), &edit, &Cancellation::new());

    assert_eq!(refused, Err(ArchiveError::EditWouldLoseItems));
    assert_eq!(fs::read(&path).unwrap(), before);
}

/// `zip` on Linux writes UTF-8 names without saying so. They are shown as
/// they are, not as code page 437, and stay when the archive changes; the
/// same bytes from an MS-DOS or Windows program are code page 437.
///
/// parity: ARC-003, ARC-030
#[test]
fn a_linux_zips_unmarked_utf8_names_are_read_as_utf8() {
    let root = tempfile::tempdir().unwrap();
    let list = |path: &Path| -> Vec<String> {
        let previews = root.path().join("previews");
        let browser = crate::archive::ArchiveBrowser::new(Arc::new(GioArchiveOpener), previews);
        let listing = browser.list(&file_uri(path), "", &Cancellation::new()).unwrap();
        listing.entries.into_iter().map(|entry| entry.name).collect()
    };
    let write = |host: u8| {
        let path = root.path().join(format!("made-by-{host}.zip"));
        python(
            &format!(
                "import sys, zipfile\n\
                 class Unmarked(zipfile.ZipInfo):\n\
                 \x20   def _encodeFilenameFlags(self): return self.filename.encode(), 0\n\
                 info = Unmarked('Übersicht.txt'); info.create_system = {host}\n\
                 with zipfile.ZipFile(sys.argv[1], 'w') as archive: archive.writestr(info, b'text')\n"
            ),
            &path,
        );
        path
    };

    let linux = write(3);
    assert_eq!(list(&linux), ["Übersicht.txt"]);
    let edit = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "New folder".to_owned(),
    };
    ArchiveEditor::new()
        .edit(&file_uri(&linux), &edit, &Cancellation::new())
        .unwrap();
    assert_eq!(list(&linux), ["New folder", "Übersicht.txt"]);
    let member = open_archive(
        &(Arc::new(GioArchiveOpener) as Arc<dyn ArchiveOpener>),
        &file_uri(&linux),
        &Cancellation::new(),
    )
    .unwrap()
    .open_member(0, None)
    .map(|mut data| data.read_chunk(&mut [0; 8]));
    assert_eq!(member.unwrap(), Ok(4), "its data opens too");
    assert_eq!(list(&write(0)), ["├£bersicht.txt"]);
}

/// An archive whose last item is deleted is an empty archive: it still
/// opens like a folder, and items can be put in again.
///
/// parity: ARC-030
#[test]
fn an_emptied_archive_opens_and_takes_items_again() {
    for name in ["box.zip", "box.tar", "box.tar.gz", "box.7z"] {
        let root = tempfile::tempdir().unwrap();
        let path = archive(root.path(), name);
        let uri = file_uri(&path);
        let cancel = Cancellation::new();
        let browser =
            crate::archive::ArchiveBrowser::new(Arc::new(GioArchiveOpener), root.path().join("previews"));

        let everything = ArchiveEdit::DeleteMembers {
            members: vec!["Photos/".to_owned(), "notes.txt".to_owned()],
        };
        ArchiveEditor::new().edit(&uri, &everything, &cancel).unwrap();

        let listing = browser.list(&uri, "", &cancel).expect(name);
        assert!(listing.entries.is_empty(), "{name}");
        let again = ArchiveEdit::AddItems {
            uris: vec![file_uri(&root.path().join("items/notes.txt"))],
            folder: String::new(),
        };
        let edited = ArchiveEditor::new().edit(&uri, &again, &cancel).expect(name);
        assert_eq!(edited.changed, ["notes.txt"], "{name}");
        assert_eq!(
            browser.list(&uri, "", &cancel).unwrap().entries.len(),
            1,
            "{name}"
        );
    }
}

/// A changed archive is written as a new file, which takes over what the
/// user attached to the old one: its colour tags and other attributes, and
/// its permissions.
///
/// parity: ARC-030
#[test]
fn a_changed_archive_keeps_its_colour_tags() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "box.zip");
    if xattr::set(&path, "user.xdg.tags", b"Red,Work").is_err() {
        // A file system without extended attributes keeps no tags.
        return;
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let edit = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "New folder".to_owned(),
    };

    ArchiveEditor::new()
        .edit(&file_uri(&path), &edit, &Cancellation::new())
        .unwrap();

    let tags = xattr::get(&path, "user.xdg.tags").unwrap();
    assert_eq!(tags.as_deref(), Some(&b"Red,Work"[..]));
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
}

/// A TAR and a 7z record exact times of any year. The list shows them,
/// extracted files get them, and a change to the archive keeps them; a 7z
/// member without a time stays without one instead of getting 1970.
///
/// parity: ARC-018, ARC-030
#[test]
fn exact_times_and_missing_times_survive() {
    // An odd second, and a year a ZIP cannot record.
    for seconds in [1_700_000_001_u64, 160_000_001] {
        for name in ["box.tar", "box.tar.gz", "box.7z"] {
            let root = tempfile::tempdir().unwrap();
            let uris = sources(root.path());
            let notes = fs::File::open(root.path().join("items/notes.txt")).unwrap();
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            notes.set_modified(time).unwrap();
            let request = CompressionRequest {
                uris,
                destination_uri: file_uri(root.path()),
                archive_name: name.to_owned(),
            };
            let cancel = Cancellation::new();
            let uri = ZipCompressor::new().compress(&request, &cancel).unwrap().uri;
            let edit = ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "New folder".to_owned(),
            };
            ArchiveEditor::new().edit(&uri, &edit, &cancel).unwrap();

            let previews = root.path().join("previews");
            let browser = crate::archive::ArchiveBrowser::new(Arc::new(GioArchiveOpener), previews);
            let listed = browser.list(&uri, "", &cancel).unwrap().entries;
            let listed = listed.iter().find(|entry| entry.name == "notes.txt").unwrap();
            assert_eq!(listed.modified, Some(seconds), "{name}");
            let factory: crate::transfer::NodeFactory = Arc::new(|uri: &str| {
                Ok(Box::new(crate::gio_node::GioNode::new(uri)) as Box<dyn crate::transfer::Node>)
            });
            let output = Arc::new(crate::archive::GioExtractionOutput);
            let request = crate::archive::ExtractionRequest {
                archive_uri: uri,
                destination_uri: file_uri(root.path()),
                folder_name: "Unpacked".to_owned(),
            };
            crate::archive::ZipExtractor::new(Arc::new(GioArchiveOpener), factory, output)
                .extract(&request, &cancel)
                .unwrap();
            let extracted = fs::metadata(root.path().join("Unpacked/notes.txt")).unwrap();
            assert_eq!(extracted.modified().unwrap(), time, "{name}");
        }
    }
    let root = tempfile::tempdir().unwrap();
    let uris = sources(root.path());
    let notes = fs::File::open(root.path().join("items/notes.txt")).unwrap();
    notes.set_modified(std::time::UNIX_EPOCH).unwrap();
    let request = CompressionRequest {
        uris,
        destination_uri: file_uri(root.path()),
        archive_name: "box.7z".to_owned(),
    };
    ZipCompressor::new()
        .compress(&request, &Cancellation::new())
        .unwrap();
    let mut file = fs::File::open(root.path().join("box.7z")).unwrap();
    let archive = sevenz_rust2::Archive::read(&mut file, &sevenz_rust2::Password::empty()).unwrap();
    let times: BTreeMap<&str, bool> = archive
        .files
        .iter()
        .map(|entry| (entry.name.as_str(), entry.has_last_modified_date))
        .collect();
    assert!(!times["notes.txt"] && times["Photos/a.jpg"], "{times:?}");
}

/// An archive opened through a link is changed where it is: the link stays
/// a link, nothing is left in either folder, and the write guard is asked
/// about the real file too.
///
/// parity: ARC-030, PROP-024
#[test]
fn an_archive_opened_through_a_link_is_changed_and_the_link_stays() {
    for name in ["box.zip", "box.tar.gz", "box.7z"] {
        let root = tempfile::tempdir().unwrap();
        let real = archive(root.path(), name);
        let desk = root.path().join("desk");
        fs::create_dir(&desk).unwrap();
        let link = desk.join(name);
        std::os::unix::fs::symlink(Path::new("..").join(name), &link).unwrap();
        let edit = ArchiveEdit::DeleteMembers {
            members: vec!["notes.txt".to_owned()],
        };
        assert!(can_edit_archive(&file_uri(&link)));

        let (guarded, before) = (file_uri(&real), fs::read(&real).unwrap());
        let refused = ArchiveEditor::new()
            .with_write_guard(move |uri| {
                if uri == guarded {
                    Err(TransferError::failed("protected"))
                } else {
                    Ok(())
                }
            })
            .edit(&file_uri(&link), &edit, &Cancellation::new());
        assert!(refused.is_err(), "{name}");
        assert_eq!(fs::read(&real).unwrap(), before, "{name}");

        let edited = ArchiveEditor::new()
            .edit(&file_uri(&link), &edit, &Cancellation::new())
            .unwrap();

        assert_eq!(edited.uri, file_uri(&link));
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("..").join(name));
        let opener: Arc<dyn ArchiveOpener> = Arc::new(GioArchiveOpener);
        let changed = open_archive(&opener, &file_uri(&real), &Cancellation::new()).unwrap();
        assert!(changed.members().iter().all(|member| member.name != "notes.txt"));
        assert_eq!(fs::read_dir(&desk).unwrap().count(), 1, "{name}");
        let hidden = fs::read_dir(root.path()).unwrap().flatten();
        assert!(!hidden
            .into_iter()
            .any(|item| item.file_name().to_string_lossy().starts_with('.')));

        // A link that leads nowhere is not offered for changes.
        fs::remove_file(&real).unwrap();
        assert!(!can_edit_archive(&file_uri(&link)));
    }
}

/// What [`plan_delete`] plans, worked out by comparing every member with
/// every target.
fn delete_one_by_one(members: &[ZipMember], targets: &[String]) -> Option<Vec<Output>> {
    let is_found = |target: &String| members.iter().any(|member| is_within(&member.name, target));
    if !targets
        .iter()
        .all(|target| !target.is_empty() && is_found(target))
    {
        return None;
    }
    let mut outputs: Vec<Output> = EditPlan::keeping_all(members)
        .into_iter()
        .zip(members)
        .filter(|(_, member)| !targets.iter().any(|target| is_within(&member.name, target)))
        .map(|(output, _)| output)
        .collect();
    for target in targets {
        let parent = parent_of(target);
        let is_removed_too = targets.iter().any(|other| is_within(parent, other));
        let is_shown = outputs.iter().any(|output| match output {
            Output::Keep { name, .. } | Output::Folder { name, .. } => name.starts_with(parent),
            Output::Added(_) | Output::Restored { .. } => false,
        });
        if !parent.is_empty() && !is_removed_too && !is_shown {
            outputs.push(Output::Folder {
                name: parent.to_owned(),
                modified: 7,
            });
        }
    }
    Some(outputs)
}

/// Removing many members plans what comparing each with every target
/// does: the same members stay in the same order, the same emptied
/// folders are kept, and a target that is not there refuses the edit.
///
/// parity: ARC-030
#[test]
fn removing_many_members_plans_what_removing_each_does() {
    let (mut planned, mut refused, mut emptied) = (0, 0, 0);
    for seed in 0..600 {
        let names = some_names(seed, 14);
        let members: Vec<ZipMember> = names.iter().map(|name| member(name)).collect();
        // Mostly what is there, some of it only as part of a path.
        let mut targets: Vec<String> = names.iter().step_by(2).cloned().collect();
        if seed % 3 == 0 {
            targets = targets.iter().map(|name| parent_of(name).to_owned()).collect();
            targets.retain(|target| !target.is_empty());
        } else if seed % 3 == 1 {
            targets.extend(some_names(seed + 5000, 1));
        }
        let expected = delete_one_by_one(&members, &targets);
        match plan_delete(&members, &targets, 7) {
            Ok(plan) => {
                emptied += plan
                    .outputs
                    .iter()
                    .filter(|output| matches!(output, Output::Folder { .. }))
                    .count();
                planned += 1;
                assert_eq!(Some(plan.outputs), expected, "{names:?} without {targets:?}");
            }
            Err(error) => {
                refused += 1;
                assert_eq!(error, ArchiveError::MemberMissing);
                assert_eq!(expected, None, "{names:?} without {targets:?}");
            }
        }
    }
    assert!(
        planned > 100 && refused > 100 && emptied > 20,
        "{planned} {refused} {emptied}"
    );
}

/// Adding many items finds the same first name that is taken as asking
/// for each, and names what it adds the same.
///
/// parity: ARC-030
#[test]
fn adding_many_items_finds_the_same_taken_name_as_asking_for_each() {
    let (mut planned, mut refused) = (0, 0);
    for seed in 0..400 {
        let members: Vec<ZipMember> = some_names(seed, 6).iter().map(|name| member(name)).collect();
        let folder = ["", "a/", "a/ab/"][usize::try_from(seed % 3).expect("small")];
        // Each item with something inside it when it is a folder.
        let mut added = CompressionPlan::default();
        let mut tops: Vec<String> = some_names(seed + 9000, 4)
            .iter()
            .filter_map(|name| name.split('/').find(|part| !part.is_empty()).map(str::to_owned))
            .collect();
        tops.dedup();
        for (index, top) in tops.iter().enumerate() {
            let inside = [format!("{top}/"), format!("{top}/inside.txt")];
            let names = if index % 2 == 0 {
                vec![top.clone()]
            } else {
                inside.to_vec()
            };
            added.entries.extend(names.into_iter().map(|name| PlannedEntry {
                source: None,
                name,
                modified: None,
                size: 0,
                mode: None,
                is_own_mode: false,
            }));
        }
        let before: Vec<String> = added.entries.iter().map(|entry| entry.name.clone()).collect();
        let names = || members.iter().map(|member| member.name.as_str());
        let taken = tops
            .iter()
            .find(|top| is_taken(names(), &format!("{folder}{top}")));
        let edit = ArchiveEdit::AddItems {
            uris: Vec::new(),
            folder: folder.to_owned(),
        };
        match (plan_edit(&members, &edit, Some(added), 7), taken) {
            (Err(error), Some(top)) => {
                refused += 1;
                assert_eq!(error, ArchiveError::MemberExists { name: top.clone() });
            }
            (Ok(plan), None) => {
                planned += 1;
                let entries = plan.added.expect("the items").entries;
                let now: Vec<String> = entries.into_iter().map(|entry| entry.name).collect();
                let expected: Vec<String> = before.iter().map(|name| format!("{folder}{name}")).collect();
                assert_eq!(now, expected);
                assert_eq!(plan.changed.len(), tops.len());
            }
            (plan, taken) => panic!("{plan:?} but {taken:?}"),
        }
    }
    assert!(planned > 50 && refused > 50, "{planned} {refused}");
}

/// Two running copies of the app that replace one archive in the same
/// moment would each put back what the other had put in place, and a change
/// said to be done was gone. The second waits for the first, but not for
/// one that hangs.
///
/// parity: ARC-030
#[test]
fn two_copies_of_the_app_take_turns_to_replace_an_archive() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "box.zip");
    let before = fs::read(&path).unwrap();
    let new_folder = |name: &str| ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: name.to_owned(),
    };
    let other_copy = File::open(root.path()).unwrap();
    flock(&other_copy, FlockOperation::LockExclusive).unwrap();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| edit(&path, &new_folder("One")).map(|_| ()));
        std::thread::sleep(TURN_LIMIT / 4);
        assert!(!waiting.is_finished(), "it waits for its turn");
        assert_eq!(fs::read(&path).unwrap(), before);
        flock(&other_copy, FlockOperation::Unlock).unwrap();
        waiting.join().unwrap().unwrap();
    });
    assert!(contents(&path).contains_key("One/"));

    flock(&other_copy, FlockOperation::LockExclusive).unwrap();
    edit(&path, &new_folder("Two")).unwrap();
    assert!(contents(&path).contains_key("Two/"));
}

/// A Cancel while another running copy of the app has its turn ends the wait
/// and keeps the archive as it was; nothing is left beside it.
///
/// parity: ARC-030
#[test]
fn a_cancel_while_waiting_for_the_turn_keeps_the_archive() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "box.zip");
    let before = fs::read(&path).unwrap();
    let delete = ArchiveEdit::DeleteMembers {
        members: vec!["notes.txt".to_owned()],
    };
    let other_copy = File::open(root.path()).unwrap();
    flock(&other_copy, FlockOperation::LockExclusive).unwrap();
    let cancel = Cancellation::new();
    let has_staging = || {
        let names = fs::read_dir(root.path()).unwrap().flatten();
        names
            .into_iter()
            .any(|entry| entry.file_name().to_string_lossy().starts_with(STAGING_PREFIX))
    };
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            ArchiveEditor::new()
                .edit(&file_uri(&path), &delete, &cancel)
                .map(|_| ())
        });
        std::thread::sleep(TURN_LIMIT / 4);
        assert!(!waiting.is_finished() && has_staging(), "it waits for its turn");
        cancel.cancel();
        assert_eq!(waiting.join().unwrap(), Err(ArchiveError::Cancelled));
    });

    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!has_staging(), "the new archive is gone");
}

/// The end of a very long file is read only for a change, and Cancel ends
/// that: 64 GB of zeros, which take no room on the disk, follow the archive.
///
/// parity: ARC-030
#[test]
fn a_very_long_end_is_read_only_for_a_change_and_can_be_cancelled() {
    let root = tempfile::tempdir().unwrap();
    let path = archive(root.path(), "box.7z");
    let length = fs::metadata(&path).unwrap().len();
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_len(length + (64 << 30)).unwrap();
    drop(file);
    let started = std::time::Instant::now();
    assert!(contents(&path).contains_key("notes.txt"));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "listed at once"
    );

    let cancel = Cancellation::new();
    let edit = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "New folder".to_owned(),
    };
    std::thread::scope(|scope| {
        let editing = scope.spawn(|| ArchiveEditor::new().edit(&file_uri(&path), &edit, &cancel));
        std::thread::sleep(std::time::Duration::from_millis(300));
        cancel.cancel();
        let started = std::time::Instant::now();
        assert_eq!(editing.join().unwrap(), Err(ArchiveError::Cancelled));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "ends at once"
        );
    });
}

/// Data in the file of an archive that is no member of it would be gone from
/// the new one, so the edit is refused: a program in front of a ZIP, a
/// second TAR joined to the first, or anything behind an archive. Zeros are
/// padding and are no reason to refuse.
///
/// parity: ARC-030
#[test]
fn an_archive_with_other_data_in_its_file_is_not_changed() {
    let root = tempfile::tempdir().unwrap();
    let edit = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "New folder".to_owned(),
    };
    let edited = |path: &Path| ArchiveEditor::new().edit(&file_uri(path), &edit, &Cancellation::new());
    for name in ["box.zip", "box.7z", "box.tar", "box.tar.gz", "box.tar.bz2"] {
        let path = archive(root.path(), name);
        let whole = fs::read(&path).unwrap();
        let mut refused = vec![[whole.as_slice(), b"appended"].concat()];
        if name == "box.zip" {
            refused.push([b"#!/bin/sh\nexit\n", whole.as_slice()].concat());
        }
        if name.starts_with("box.tar") {
            refused.push([whole.as_slice(), whole.as_slice()].concat());
        }
        for bytes in refused {
            fs::write(&path, &bytes).unwrap();
            assert_eq!(edited(&path), Err(ArchiveError::EditWouldLoseItems), "{name}");
            assert_eq!(fs::read(&path).unwrap(), bytes, "{name} is as it was");
        }
        fs::write(&path, [whole.as_slice(), &[0; 700]].concat()).unwrap();
        edited(&path).unwrap_or_else(|error| panic!("{name} with padding: {error}"));
        fs::remove_file(&path).unwrap();
        fs::remove_dir_all(root.path().join("items")).unwrap();
    }
}

/// Each member of the TAR at `path` with its date and pax records, and the
/// records of the whole archive, as Python reads them.
fn python_tar_records(path: &Path) -> Vec<String> {
    let script = "import sys, tarfile\n\
                  with tarfile.open(sys.argv[1]) as archive:\n\
                  \x20   for i in archive: print(i.name, i.mtime, i.type, i.linkname, sorted(i.pax_headers.items()))\n\
                  \x20   print(archive.pax_headers)\n";
    let output = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(path)
        .output()
        .expect("Python 3 is required to read archives");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    text.lines().map(str::to_owned).collect()
}

/// A changed TAR keeps the pax records of its members, which hold what a
/// header has no room for: parts of a second, extended attributes, access
/// lists; the comment of the whole archive; and dates before 1970. Records
/// that speak of every member at once would change new ones too, so such an
/// archive is not changed.
///
/// parity: ARC-030
#[test]
fn pax_records_a_tar_keeps_are_the_same_after_a_change() {
    let root = tempfile::tempdir().unwrap();
    let script = "import io, sys, tarfile\n\
                  headers = {sys.argv[3]: 'made-up'}\n\
                  with tarfile.open(sys.argv[1], 'w:' + sys.argv[2], format=tarfile.PAX_FORMAT, pax_headers=headers) as archive:\n\
                  \x20   for name, kind, time in (('Docs', b'5', 1e9 + .5), ('Docs/a.txt', b'0', -86400.25), ('l' * 120, b'2', 5), ('plain.txt', b'0', 7)):\n\
                  \x20       member = tarfile.TarInfo(name)\n\
                  \x20       member.type, member.mtime = kind, time\n\
                  \x20       if kind == b'0': member.size = 4\n\
                  \x20       if kind == b'2': member.linkname = 'Docs/a.txt'\n\
                  \x20       if name != 'plain.txt': member.pax_headers = {'SCHILY.xattr.user.note': 'of ' + name[:9], 'atime': '12.75'}\n\
                  \x20       archive.addfile(member, io.BytesIO(b'text'))\n\
                  with tarfile.open(sys.argv[1] + '.gnu', 'w', format=tarfile.GNU_FORMAT) as archive:\n\
                  \x20   member = tarfile.TarInfo('old.txt'); member.mtime = -86400; archive.addfile(member)\n";
    let write = |path: &Path, kind: &str, key: &str| {
        let written = std::process::Command::new("python3")
            .args(["-I", "-c", script])
            .arg(path)
            .args([kind, key])
            .status()
            .expect("Python 3 is required to write reference archives");
        assert!(written.success());
    };
    let edit = |path: &Path, edit: &ArchiveEdit| {
        ArchiveEditor::new().edit(&file_uri(path), edit, &Cancellation::new())
    };
    let folder = ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "New folder".to_owned(),
    };
    for (name, kind) in [("box.tar", ""), ("box.tar.gz", "gz"), ("box.tar.xz", "xz")] {
        let path = root.path().join(name);
        write(&path, kind, "comment");
        let before = python_tar_records(&path);
        assert!(
            before[1].contains("-86400.25") && before[4].contains("made-up"),
            "{before:?}"
        );

        edit(&path, &folder).unwrap();
        let after = python_tar_records(&path);
        // The name of 120 letters is in GNU's form now, not in a record.
        let shown = |line: &String| {
            line.replace(&format!("('path', '{}')", "l".repeat(120)), "")
                .replace(", ]", "]")
        };
        assert_eq!(
            after[..4].iter().map(shown).collect::<Vec<_>>(),
            before[..4].iter().map(shown).collect::<Vec<_>>(),
            "{name}"
        );
        assert_eq!(after[5], before[4], "{name}: the archive's comment");
        assert!(
            !after[4].contains("atime"),
            "the new folder has no record of another: {after:?}"
        );

        let rename = ArchiveEdit::RenameMember {
            member: "Docs/a.txt".to_owned(),
            new_name: "b.txt".to_owned(),
        };
        edit(&path, &rename).unwrap();
        let renamed = python_tar_records(&path);
        assert_eq!(
            renamed[1],
            before[1].replace("Docs/a.txt ", "Docs/b.txt "),
            "{name}"
        );

        write(&path, kind, "mtime");
        let bytes = fs::read(&path).unwrap();
        assert_eq!(edit(&path, &folder), Err(ArchiveError::EditWouldLoseItems));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let old = root.path().join("old.tar");
    fs::rename(root.path().join("box.tar.gnu"), &old).unwrap();
    edit(&old, &folder).unwrap();
    assert!(python_tar_records(&old)[0].starts_with("old.txt -86400"));
}

/// A changed 7z keeps the dates of its members to the last digit, the
/// created and accessed ones too, and their attributes, such as Windows'
/// Hidden; and what it does not record stays unrecorded.
///
/// parity: ARC-030
#[test]
fn a_changed_7z_keeps_the_dates_and_attributes_of_a_7z_from_windows() {
    const TIME: u64 = 133_000_000_000_000_007;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("box.7z");
    let mut writer = sevenz_rust2::ArchiveWriter::create(&path).unwrap();
    let items = [
        ("Docs", true, 0x10),
        ("Docs/a.txt", false, 0x23),
        ("empty.txt", false, 0x20),
        ("plain.txt", false, 0),
    ];
    for (name, is_folder, attributes) in items {
        let mut entry = sevenz_rust2::ArchiveEntry::new();
        name.clone_into(&mut entry.name);
        entry.is_directory = is_folder;
        entry.has_stream = name.ends_with("a.txt") || name == "plain.txt";
        if attributes != 0 {
            entry.has_windows_attributes = true;
            entry.windows_attributes = attributes;
            entry.has_last_modified_date = true;
            entry.last_modified_date = sevenz_rust2::NtTime::from(TIME);
            entry.has_creation_date = true;
            entry.creation_date = sevenz_rust2::NtTime::from(TIME + 1);
            entry.has_access_date = name != "empty.txt";
            entry.access_date = sevenz_rust2::NtTime::from(TIME + 2);
        }
        let data = entry.has_stream.then_some(&b"text"[..]);
        writer.push_archive_entry(entry, data).unwrap();
    }
    writer.finish().unwrap();
    let recorded = || {
        let mut file = fs::File::open(&path).unwrap();
        let archive = sevenz_rust2::Archive::read(&mut file, &sevenz_rust2::Password::empty()).unwrap();
        let entries = archive.files.into_iter().map(|entry| {
            let times = [
                entry.has_last_modified_date.then_some(entry.last_modified_date),
                entry.has_creation_date.then_some(entry.creation_date),
                entry.has_access_date.then_some(entry.access_date),
            ];
            let attributes = entry.has_windows_attributes.then_some(entry.windows_attributes);
            (
                entry.name,
                times.map(|time| time.map(u64::from)),
                attributes,
                entry.size,
            )
        });
        entries.collect::<Vec<_>>()
    };
    let before = recorded();
    assert_eq!(before.len(), 4);

    ArchiveEditor::new()
        .edit(
            &file_uri(&path),
            &ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "New folder".to_owned(),
            },
            &Cancellation::new(),
        )
        .unwrap();

    let after = recorded();
    assert_eq!(after[..4], before[..]);
    assert_eq!(after[4].0, "New folder");
    assert!(after[4].1[0].is_some() && after[4].2.is_some());
}

/// What the directory of the ZIP at `path` records of each member, and the
/// extra fields in front of its data, as Python reads them.
fn python_records(path: &Path) -> Vec<String> {
    let script = "import struct, sys, zipfile\n\
                  with zipfile.ZipFile(sys.argv[1]) as archive:\n\
                  \x20   assert archive.testzip() is None\n\
                  \x20   for i in archive.infolist():\n\
                  \x20       archive.fp.seek(i.header_offset + 26)\n\
                  \x20       name, extra = struct.unpack('<HH', archive.fp.read(4))\n\
                  \x20       archive.fp.seek(name, 1)\n\
                  \x20       local = archive.fp.read(extra).hex()\n\
                  \x20       print(i.filename, i.comment, i.internal_attr, i.extra.hex(), local, i.flag_bits & 0x800)\n";
    let output = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(path)
        .env("PYTHONIOENCODING", "utf-8")
        .output()
        .expect("Python 3 is required to read archives");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    text.lines().map(str::to_owned).collect()
}

/// The comments and extra fields of the members a ZIP keeps are the same
/// after a change: exact dates, owners and whatever a program put there. The
/// ZIP64 field alone is written where the new archive needs one, and a
/// renamed member does not keep its old name in one.
///
/// parity: ARC-030
#[test]
fn members_a_zip_keeps_have_their_comments_and_extra_fields() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("box.zip");
    let script = "import struct, sys, zipfile, zlib\n\
                  stamp = struct.pack('<HHBl', 0x5455, 5, 1, 1000000001)\n\
                  named = struct.pack('<HHBL', 0x7075, 10, 1, zlib.crc32(b'b.txt')) + b'b.txt'\n\
                  with zipfile.ZipFile(sys.argv[1], 'w') as archive:\n\
                  \x20   for name, extra in (('a.txt', stamp), ('b.txt', named + stamp), ('Docs/', stamp), ('c.txt', b'')):\n\
                  \x20       member = zipfile.ZipInfo(name)\n\
                  \x20       member.extra, member.internal_attr = extra, 1\n\
                  \x20       member.comment = b'made-up \\x81 ' + name.encode()\n\
                  \x20       with archive.open(member, 'w', force_zip64=name == 'c.txt') as data:\n\
                  \x20           data.write(b'' if name == 'Docs/' else b'text')\n";
    let written = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(&path)
        .status()
        .expect("Python 3 is required to write reference archives");
    assert!(written.success());
    let before = python_records(&path);
    assert!(before[0].contains("55540500"), "{before:?}");

    let edit = |edit: &ArchiveEdit| {
        ArchiveEditor::new()
            .edit(&file_uri(&path), edit, &Cancellation::new())
            .unwrap();
        python_records(&path)
    };
    let after = edit(&ArchiveEdit::CreateFolder {
        folder: String::new(),
        name: "New folder".to_owned(),
    });
    assert_eq!(after[..3], before[..3]);
    // Only its sizes were in the field that is gone.
    assert!(
        after[3].starts_with("c.txt b'made-up \\x81 c.txt' 1  "),
        "{after:?}"
    );

    let renamed = edit(&ArchiveEdit::RenameMember {
        member: "b.txt".to_owned(),
        new_name: "d.txt".to_owned(),
    });
    assert!(
        renamed[1].starts_with("d.txt b'made-up \\x81 b.txt' 1 55540500"),
        "{renamed:?}"
    );
    assert!(!renamed[1].contains("7570"), "{renamed:?}");
}

/// A member an old program packed has its name and its comment in the letters
/// of DOS. Kept under its name, it keeps both as they were, without the mark
/// for UTF-8. Given a new name those letters cannot hold, the name is written
/// in UTF-8, and the mark for that speaks of both, so the comment is as well: other programs refuse a
/// mark that is not true.
///
/// parity: ARC-030
#[test]
fn a_comment_in_old_letters_goes_with_its_name_into_utf_8() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("box.zip");
    let script = "import sys, zipfile\n\
                  class Old(zipfile.ZipInfo):\n\
                  \x20   def _encodeFilenameFlags(self):\n\
                  \x20       return self.filename.encode('cp437'), self.flag_bits & ~0x800\n\
                  with zipfile.ZipFile(sys.argv[1], 'w') as archive:\n\
                  \x20   for name in ('caf\\xe9.txt', 'plain.txt'):\n\
                  \x20       member = Old(name)\n\
                  \x20       member.comment = 'made-up \\xe9'.encode('cp437')\n\
                  \x20       archive.writestr(member, b'text')\n";
    let written = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(&path)
        .status()
        .expect("Python 3 is required to write reference archives");
    assert!(written.success());
    edit(
        &path,
        &ArchiveEdit::CreateFolder {
            folder: String::new(),
            name: "New folder".to_owned(),
        },
    )
    .unwrap();

    let after = python_records(&path);
    for (index, name) in [(0, "caf\u{e9}.txt"), (1, "plain.txt")] {
        assert!(
            after[index].starts_with(&format!("{name} b'made-up \\x82' ")) && after[index].ends_with(" 0"),
            "unchanged, and without the mark: {after:?}"
        );
    }

    edit(
        &path,
        &ArchiveEdit::RenameMember {
            member: "caf\u{e9}.txt".to_owned(),
            new_name: "\u{65e5}.txt".to_owned(),
        },
    )
    .unwrap();
    let after = python_records(&path);
    let renamed = after
        .iter()
        .find(|record| record.starts_with("\u{65e5}.txt "))
        .expect("renamed");
    assert!(
        renamed.starts_with("\u{65e5}.txt b'made-up \\xc3\\xa9' ") && renamed.ends_with(" 2048"),
        "{after:?}"
    );
}
