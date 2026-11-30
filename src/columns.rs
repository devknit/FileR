//! The columns of the details view. Each has a fixed id (kept in saved
//! settings): 0 = name, the rest as in `ALL`.

use crate::tab::SortKey;

pub const NAME: usize = 0;
pub const TYPE: usize = 1;
pub const MODIFIED: usize = 2;
pub const FOLDERS: usize = 3;
pub const FILES: usize = 4;
pub const SIZE: usize = 5;
pub const CREATED: usize = 6;
pub const ACCESSED: usize = 7;
pub const VOLUME_USAGE: usize = 8;
pub const FOLDER_USAGE: usize = 9;
/// Empty 1..=4.
pub const EMPTY: usize = 10;
pub const COUNT: usize = 14;

/// Columns shown out of the box, in order.
pub const FACTORY: [usize; 4] = [NAME, SIZE, TYPE, MODIFIED];

/// Width of each column out of the box (the name column takes the rest).
pub const FACTORY_WIDTHS: [f32; COUNT] = [0.0, 110.0, 150.0, 66.0, 66.0, 80.0, 150.0, 150.0, 140.0, 140.0, 60.0, 60.0, 60.0, 60.0];

/// The header label (empty columns have none).
pub fn header(id: usize) -> String {
    match id {
        NAME => crate::i18n::tr("col.name"),
        TYPE => crate::i18n::tr("col.type"),
        MODIFIED => crate::i18n::tr("col.modified"),
        FOLDERS => crate::i18n::tr("col.folders"),
        FILES => crate::i18n::tr("col.files"),
        SIZE => crate::i18n::tr("col.size"),
        CREATED => crate::i18n::tr("col.created"),
        ACCESSED => crate::i18n::tr("col.accessed"),
        VOLUME_USAGE => crate::i18n::tr("col.volume_usage"),
        FOLDER_USAGE => crate::i18n::tr("col.folder_usage"),
        _ => String::new(),
    }
}

/// What clicking the header sorts by.
pub fn sort_key(id: usize) -> Option<SortKey> {
    match id {
        NAME => Some(SortKey::Name),
        TYPE => Some(SortKey::Type),
        MODIFIED => Some(SortKey::Modified),
        FOLDERS => Some(SortKey::Folders),
        FILES => Some(SortKey::Files),
        SIZE | VOLUME_USAGE | FOLDER_USAGE => Some(SortKey::Size),
        CREATED => Some(SortKey::Created),
        ACCESSED => Some(SortKey::Accessed),
        _ => None,
    }
}

/// The entries of the column menu's list, as in File Pilot: label key and
/// the columns each one shows ("Total Items" is the folder and file counts).
pub const CHOICES: [(&str, &[usize]); 13] = [
    ("col.name", &[NAME]),
    ("col.type", &[TYPE]),
    ("col.size", &[SIZE]),
    ("col.total_items", &[FOLDERS, FILES]),
    ("col.created", &[CREATED]),
    ("col.modified", &[MODIFIED]),
    ("col.accessed", &[ACCESSED]),
    ("col.volume_usage", &[VOLUME_USAGE]),
    ("col.folder_usage", &[FOLDER_USAGE]),
    ("col.empty1", &[EMPTY]),
    ("col.empty2", &[EMPTY + 1]),
    ("col.empty3", &[EMPTY + 2]),
    ("col.empty4", &[EMPTY + 3]),
];

/// A saved column order, if it is usable: the name column once, no column
/// twice, only known columns.
pub fn valid_order(order: &[usize]) -> bool {
    let mut seen = [false; COUNT];
    for &c in order {
        if c >= COUNT || seen[c] {
            return false;
        }
        seen[c] = true;
    }
    seen[NAME]
}

/// Saved widths: the older layout kept the five columns after the name.
pub fn widths_from(saved: &[f32]) -> [f32; COUNT] {
    let mut w = FACTORY_WIDTHS;
    if saved.len() == 5 {
        w[1..6].copy_from_slice(saved);
    } else if saved.len() == COUNT {
        w.copy_from_slice(saved);
    }
    w
}

/// Shows or hides the columns of a menu entry; shown ones go at the end.
pub fn toggle(order: &mut Vec<usize>, cols: &[usize]) {
    if cols.contains(&NAME) {
        return;
    }
    if cols.iter().all(|c| order.contains(c)) {
        order.retain(|c| !cols.contains(c));
    } else {
        for c in cols {
            if !order.contains(c) {
                order.push(*c);
            }
        }
    }
}

/// Moves a column one place left (`-1`) or right (`1`).
pub fn shift(order: &mut [usize], col: usize, by: i32) {
    if let Some(i) = order.iter().position(|c| *c == col) {
        let j = i as i32 + by;
        if j >= 0 && (j as usize) < order.len() {
            order.swap(i, j as usize);
        }
    }
}

/// The entries of the column menu's list (indices into `CHOICES`): the
/// shown ones in their on-screen order, then the hidden ones.
pub fn menu_order(order: &[usize]) -> Vec<usize> {
    let first = |k: usize| CHOICES[k].1.iter().filter_map(|c| order.iter().position(|o| o == c)).min();
    let mut shown: Vec<(usize, usize)> = (0..CHOICES.len()).filter_map(|k| first(k).map(|p| (p, k))).collect();
    shown.sort_unstable();
    let mut out: Vec<usize> = shown.into_iter().map(|(_, k)| k).collect();
    out.extend((0..CHOICES.len()).filter(|k| first(*k).is_none()));
    out
}

/// Moves the columns of menu entry `choice` (shown) next to those of
/// `target` (shown): after them when `after`, else before them. The
/// columns of one entry stay together.
pub fn move_choice(order: &mut Vec<usize>, choice: usize, target: usize, after: bool) {
    if choice == target {
        return;
    }
    let cols: Vec<usize> = order.iter().copied().filter(|c| CHOICES[choice].1.contains(c)).collect();
    if cols.is_empty() || !CHOICES[target].1.iter().any(|c| order.contains(c)) {
        return;
    }
    order.retain(|c| !cols.contains(c));
    let at = if after {
        order.iter().rposition(|c| CHOICES[target].1.contains(c)).map_or(order.len(), |i| i + 1)
    } else {
        order.iter().position(|c| CHOICES[target].1.contains(c)).unwrap_or(0)
    };
    for (k, c) in cols.into_iter().enumerate() {
        order.insert(at + k, c);
    }
}

/// Puts the shown columns in the order of the menu entries `choices`
/// (each entry's columns together).
pub fn reorder(order: &mut Vec<usize>, choices: &[usize]) {
    let mut out: Vec<usize> = Vec::new();
    for &k in choices {
        let add: Vec<usize> = order.iter().copied().filter(|c| CHOICES[k].1.contains(c) && !out.contains(c)).collect();
        out.extend(add);
    }
    out.extend(order.iter().copied().filter(|c| !out.contains(c)).collect::<Vec<_>>());
    *order = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_lists_shown_columns_in_order_then_hidden_ones() {
        // name, size, type, total items shown (size before type).
        let order = vec![NAME, SIZE, TYPE, FOLDERS, FILES];
        let m = menu_order(&order);
        assert_eq!(&m[..4], &[0, 2, 1, 3]);
        assert_eq!(m.len(), CHOICES.len());
        assert_eq!(m[4], 4, "hidden ones in the usual order: created first");
    }

    #[test]
    fn reordering_follows_the_menu_entries() {
        let mut o = vec![NAME, TYPE, FOLDERS, FILES, SIZE];
        // size, total items, name, type
        reorder(&mut o, &[2, 3, 0, 1]);
        assert_eq!(o, vec![SIZE, FOLDERS, FILES, NAME, TYPE]);
    }

    #[test]
    fn moving_an_entry_keeps_its_columns_together() {
        let mut o = vec![NAME, TYPE, FOLDERS, FILES, SIZE];
        // Total items (3) before type (1).
        move_choice(&mut o, 3, 1, false);
        assert_eq!(o, vec![NAME, FOLDERS, FILES, TYPE, SIZE]);
        // Name (0) after size (2).
        move_choice(&mut o, 0, 2, true);
        assert_eq!(o, vec![FOLDERS, FILES, TYPE, SIZE, NAME]);
        // A hidden entry does not move.
        move_choice(&mut o, 4, 1, false);
        assert_eq!(o, vec![FOLDERS, FILES, TYPE, SIZE, NAME]);
    }

    #[test]
    fn toggling_adds_at_the_end_and_removes() {
        let mut o = vec![NAME, TYPE, MODIFIED, FOLDERS, FILES, SIZE];
        toggle(&mut o, &[CREATED]);
        assert_eq!(o.last(), Some(&CREATED));
        toggle(&mut o, &[FOLDERS, FILES]);
        assert!(!o.contains(&FOLDERS) && !o.contains(&FILES));
        toggle(&mut o, &[FOLDERS, FILES]);
        assert_eq!(&o[o.len() - 2..], &[FOLDERS, FILES]);
        toggle(&mut o, &[NAME]);
        assert!(o.contains(&NAME), "the name column stays");
    }

    #[test]
    fn factory_columns_are_size_type_and_modified_after_the_name() {
        assert_eq!(FACTORY, [NAME, SIZE, TYPE, MODIFIED]);
        assert!(valid_order(&FACTORY));
    }

    #[test]
    fn saved_layouts_are_checked_and_old_widths_carried_over() {
        assert!(valid_order(&[0, 1, 2, 3, 4, 5]));
        assert!(valid_order(&[1, 0]));
        assert!(!valid_order(&[1, 2]));
        assert!(!valid_order(&[0, 1, 1]));
        assert!(!valid_order(&[0, 99]));
        let w = widths_from(&[10.0, 20.0, 30.0, 40.0, 50.0]);
        assert_eq!(&w[1..6], &[10.0, 20.0, 30.0, 40.0, 50.0]);
        assert_eq!(w[CREATED], FACTORY_WIDTHS[CREATED]);
    }

    #[test]
    fn shifting_stops_at_the_ends() {
        let mut o = vec![0, 1, 2];
        shift(&mut o, 0, -1);
        assert_eq!(o, vec![0, 1, 2]);
        shift(&mut o, 0, 1);
        assert_eq!(o, vec![1, 0, 2]);
        shift(&mut o, 2, 1);
        assert_eq!(o, vec![1, 0, 2]);
    }
}
