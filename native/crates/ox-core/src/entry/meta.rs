// SPDX-License-Identifier: AGPL-3.0-only
//! What a listed item carries beyond the Details columns: the other times,
//! the owner, the permissions and a link's target, which the Sort menu
//! offers as Dolphin's further sort roles (VIEW-019).

use super::attributes::{signed_time_attribute, string_attribute};

/// The permission bits of a Unix mode, without the file type.
const PERMISSION_BITS: u32 = 0o7777;

/// An item's further properties; each is `None` where the backend did not
/// report it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryMeta {
    /// Creation time, seconds since the Unix epoch.
    pub created: Option<i64>,
    /// Last access time, seconds since the Unix epoch.
    pub accessed: Option<i64>,
    /// The owner's user name.
    pub owner: Option<String>,
    /// The owning group's name.
    pub group: Option<String>,
    /// The permission bits (`0o755`).
    pub permissions: Option<u32>,
    /// Where a symbolic link points.
    pub link_target: Option<String>,
    /// 最近使用列表（`recent:`）或最近访问位置记录的使用时间，Unix 时间戳秒数；其他项目为 `None`。
    pub recent_used: Option<i64>,
    /// For a row of Recently used files (`recent:`), the file it stands
    /// for: `GVfs` names it only in `standard::target-uri`, as the row's own
    /// name is a hash of it. Kept only when it normalises to a real
    /// location, never a virtual one.
    pub recent_target: Option<String>,
    /// For an item in the Recycle Bin (`trash:`), the local file that
    /// holds it in the trash folder, as `GVfs` names it in
    /// `standard::target-uri`; `None` for any other item.
    pub trash_file: Option<String>,
    /// For an item in the Recycle Bin, when it was deleted, as its
    /// description says it: without a time zone, so it stays the same when
    /// the computer's changes. `None` for any other item.
    pub trash_date: Option<String>,
    /// For a Google Docs, Sheets or Slides file on Google Drive, which has
    /// no file to download, the `https:` page `GVfs` names in
    /// `standard::target-uri`, where the browser opens it (DEV-013).
    pub web_target: Option<String>,
    /// For a photo listed in Gallery, when it was taken: its EXIF
    /// `DateTimeOriginal` in local time, seconds since the Unix epoch.
    /// `None` everywhere else, and for a photo without one.
    pub taken: Option<u64>,
    /// For a photo listed in Gallery, its width and height in pixels as
    /// it is shown, after its EXIF orientation; `None` everywhere else,
    /// and for a picture whose size could not be read.
    pub pixel_size: Option<(u32, u32)>,
    /// The colours the item is tagged with ([`crate::tags`]), read while
    /// colour tags are on and the item is on this computer; `None` when
    /// they were not read.
    pub colour_tags: Option<crate::tags::ColourTags>,
    /// For a file listed inside a ZIP, what the ZIP records of it; `None`
    /// everywhere else, and for a folder.
    pub zipped: Option<ZippedFacts>,
}

/// What a ZIP records of a file in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZippedFacts {
    /// Its size in the ZIP, in bytes.
    pub compressed_size: u64,
    /// Whether it is encrypted, so that opening it needs the password.
    pub is_encrypted: bool,
}

impl ZippedFacts {
    /// How much smaller the file is in the ZIP than its `size` unpacked,
    /// in whole percent; 0 for one that is not smaller.
    pub fn saved_percent(self, size: u64) -> u64 {
        let saved = u128::from(size.saturating_sub(self.compressed_size));
        let percent = (saved * 100 + u128::from(size) / 2)
            .checked_div(u128::from(size))
            .unwrap_or(0);
        u64::try_from(percent).unwrap_or(0)
    }
}

impl EntryMeta {
    /// The properties `info` reports.
    pub(super) fn from_info(info: &gio::FileInfo) -> Self {
        let permissions = info
            .has_attribute("unix::mode")
            .then(|| info.attribute_uint32("unix::mode") & PERMISSION_BITS);
        Self {
            created: signed_time_attribute(info, "time::created"),
            accessed: signed_time_attribute(info, "time::access"),
            owner: string_attribute(info, "owner::user"),
            group: string_attribute(info, "owner::group"),
            permissions,
            trash_date: string_attribute(info, "trash::deletion-date"),
            // A byte string, so not one of the text attributes.
            link_target: info
                .has_attribute("standard::symlink-target")
                .then(|| info.symlink_target())
                .flatten()
                .map(|target| target.display().to_string()),
            // GIO 在 `recent::modified` 中用有符号 64 位整数保存最近使用时间，而非 `time::*` 的 uint64。
            recent_used: info
                .has_attribute("recent::modified")
                .then(|| info.attribute_int64("recent::modified")),
            recent_target: None,
            trash_file: None,
            web_target: None,
            taken: None,
            pixel_size: None,
            colour_tags: None,
            zipped: None,
        }
    }

    /// The permissions as `ls` writes them, such as `rwxr-xr-x`; empty when
    /// unknown.
    pub fn permissions_text(&self) -> String {
        let Some(mode) = self.permissions else {
            return String::new();
        };
        let mut text = String::with_capacity(9);
        for shift in [6, 3, 0] {
            let bits = (mode >> shift) & 0o7;
            text.push(if bits & 0o4 == 0 { '-' } else { 'r' });
            text.push(if bits & 0o2 == 0 { '-' } else { 'w' });
            let executable = bits & 0o1 != 0;
            let special = match shift {
                6 => 0o4000,
                3 => 0o2000,
                _ => 0o1000,
            };
            text.push(match (mode & special != 0, executable, shift) {
                (true, true, 0) => 't',
                (true, false, 0) => 'T',
                (true, true, _) => 's',
                (true, false, _) => 'S',
                (false, true, _) => 'x',
                (false, false, _) => '-',
            });
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: ARC-031
    #[test]
    fn the_ratio_is_the_share_of_the_size_saved() {
        let packed = |compressed_size| ZippedFacts {
            compressed_size,
            is_encrypted: false,
        };
        assert_eq!(packed(25).saved_percent(100), 75);
        assert_eq!(packed(1).saved_percent(3), 67);
        assert_eq!(packed(100).saved_percent(100), 0, "stored");
        assert_eq!(packed(112).saved_percent(100), 0, "larger, as an encrypted one");
        assert_eq!(packed(0).saved_percent(0), 0, "empty");
        assert_eq!(packed(0).saved_percent(u64::MAX), 100);
    }

    #[test]
    fn listed_properties_are_read_and_permissions_written_as_ls_does() {
        let info = gio::FileInfo::new();
        info.set_attribute_uint64("time::created", 100);
        info.set_attribute_int64("recent::modified", 1_700_000_000);
        info.set_attribute_string("owner::user", "ada");
        info.set_attribute_uint32("unix::mode", 0o100_754);
        let meta = EntryMeta::from_info(&info);
        assert_eq!(meta.created, Some(100));
        assert_eq!(meta.accessed, None);
        assert_eq!(meta.recent_used, Some(1_700_000_000));
        assert_eq!(meta.owner.as_deref(), Some("ada"));
        assert_eq!(meta.permissions, Some(0o754));
        assert_eq!(meta.permissions_text(), "rwxr-xr--");
        let special = EntryMeta {
            permissions: Some(0o7740),
            ..EntryMeta::default()
        };
        assert_eq!(special.permissions_text(), "rwsr-S--T");
        assert_eq!(EntryMeta::default().permissions_text(), "");
    }
}
