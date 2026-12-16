type ItemMatch = (u32, PackedItem);

use super::conversation_history_packed::{
    ALIAS_NONE, ITEM_NONE, MAX_LONG_ALIASES, MAX_PACKED_ITEMS, PackedAliasLong, PackedAliasMed,
    PackedAliasTiny, PackedIntern, PackedItem, PagedVec, alias_key_tag, alias_split_tags,
    alias_val_prefix, binary_search_run, item_hint, key_tag_and_body, merge_trailing_runs,
    run_bounds, str_hint_22, str_hint_31,
};
use super::conversation_source_view::{
    SourceErr, SourceView, compare_token_to_str, compare_tokens, decode_token_bounded,
};
use core::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dir {
    Left,
    Right,
}

trait AvlStorage {
    fn children(&self, idx: u32) -> (u32, u32, i8);
    fn set_node(&mut self, idx: u32, left: u32, right: u32, balance: i8);
}

impl AvlStorage for PagedVec<46> {
    fn children(&self, idx: u32) -> (u32, u32, i8) {
        let item = PackedItem::decode(self.get_raw(usize::try_from(idx).unwrap_or(0)));
        (item.left, item.right, item.balance)
    }

    fn set_node(&mut self, idx: u32, left: u32, right: u32, balance: i8) {
        let i = usize::try_from(idx).unwrap_or(0);
        let mut item = PackedItem::decode(self.get_raw(i));
        item.left = left;
        item.right = right;
        item.balance = balance;
        if let Some(raw) = item.encode() {
            self.set_raw(i, raw);
        }
    }
}

impl AvlStorage for PagedVec<16> {
    fn children(&self, idx: u32) -> (u32, u32, i8) {
        let a = PackedAliasLong::decode(self.get_raw(usize::try_from(idx).unwrap_or(0)));
        (a.left, a.right, a.balance)
    }

    fn set_node(&mut self, idx: u32, left: u32, right: u32, balance: i8) {
        let i = usize::try_from(idx).unwrap_or(0);
        let mut a = PackedAliasLong::decode(self.get_raw(i));
        a.left = left;
        a.right = right;
        a.balance = balance;
        if let Some(raw) = a.encode() {
            self.set_raw(i, raw);
        }
    }
}

fn rotate_right<S: AvlStorage>(store: &mut S, p: u32) -> u32 {
    let (c, pr, _) = store.children(p);
    let (cl, cr, _) = store.children(c);
    store.set_node(p, cr, pr, 0);
    store.set_node(c, cl, p, 0);
    c
}

fn rotate_left<S: AvlStorage>(store: &mut S, p: u32) -> u32 {
    let (pl, c, _) = store.children(p);
    let (cl, cr, _) = store.children(c);
    store.set_node(p, pl, cl, 0);
    store.set_node(c, p, cr, 0);
    c
}

fn rotate_left_right<S: AvlStorage>(store: &mut S, p: u32) -> u32 {
    let (c, pr, _) = store.children(p);
    let (cl, g, _) = store.children(c);
    let (gl, gr, gb) = store.children(g);
    let (cb, pb) = match gb {
        -1 => (0, 1),
        1 => (-1, 0),
        _ => (0, 0),
    };
    store.set_node(c, cl, gl, cb);
    store.set_node(p, gr, pr, pb);
    store.set_node(g, c, p, 0);
    g
}

fn rotate_right_left<S: AvlStorage>(store: &mut S, p: u32) -> u32 {
    let (pl, c, _) = store.children(p);
    let (g, cr, _) = store.children(c);
    let (gl, gr, gb) = store.children(g);
    let (pb, cb) = match gb {
        -1 => (0, 1),
        1 => (-1, 0),
        _ => (0, 0),
    };
    store.set_node(p, pl, gl, pb);
    store.set_node(c, gr, cr, cb);
    store.set_node(g, p, c, 0);
    g
}

fn rebalance_node<S: AvlStorage>(store: &mut S, p: u32, dir: Dir) -> Option<u32> {
    let (pl, pr, pb) = store.children(p);
    let next = match dir {
        Dir::Left => pb.saturating_sub(1),
        Dir::Right => pb.saturating_add(1),
    };
    if (-1..=1).contains(&next) {
        store.set_node(p, pl, pr, next);
        return None;
    }
    let root = if next < -1 {
        let (_, _, cb) = store.children(pl);
        if cb <= 0 {
            rotate_right(store, p)
        } else {
            rotate_left_right(store, p)
        }
    } else {
        let (_, _, cb) = store.children(pr);
        if cb >= 0 {
            rotate_left(store, p)
        } else {
            rotate_right_left(store, p)
        }
    };
    Some(root)
}

fn attach_child<S: AvlStorage>(
    store: &mut S,
    root: &mut u32,
    parent: Option<(u32, Dir)>,
    child: u32,
) {
    match parent {
        None => *root = child,
        Some((p, Dir::Left)) => {
            let (_, pr, pb) = store.children(p);
            store.set_node(p, child, pr, pb);
        }
        Some((p, Dir::Right)) => {
            let (pl, _, pb) = store.children(p);
            store.set_node(p, pl, child, pb);
        }
    }
}

fn avl_rebalance_up<S: AvlStorage>(
    store: &mut S,
    root: &mut u32,
    path: &[(u32, Dir)],
    new_node: u32,
) {
    attach_child(store, root, path.last().copied(), new_node);
    let mut i = path.len();
    while i > 0 {
        i = i.saturating_sub(1);
        let Some(&(p, dir)) = path.get(i) else {
            break;
        };
        if let Some(sub_root) = rebalance_node(store, p, dir) {
            let grand = i.checked_sub(1).and_then(|g| path.get(g).copied());
            attach_child(store, root, grand, sub_root);
            return;
        }
        let (_, _, pb) = store.children(p);
        if pb == 0 {
            return;
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ItemLookupKey<'a> {
    pub(super) role: u8,
    pub(super) anchor_prefix: u8,
    pub(super) anchor: &'a str,
    pub(super) slot: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AliasMatch {
    Inline { tags: u8, val: String },
    Source { tags: u8, val_pos: u32 },
}

impl AliasMatch {
    pub(super) fn resolve_value(
        &self,
        view: &mut SourceView<'_>,
        max_bytes: usize,
    ) -> Result<String, SourceErr> {
        match self {
            Self::Inline { tags, val } => Ok(format!("{}{val}", alias_val_prefix(*tags))),
            Self::Source { tags, val_pos } => {
                let raw = decode_token_bounded(view, *val_pos, max_bytes)?;
                Ok(format!("{}{raw}", alias_val_prefix(*tags)))
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct PackedIndex {
    pub(super) items: PagedVec<46>,
    items_root: u32,
    pub(super) seen: PagedVec<16>,
    pub(super) intern: PagedVec<6>,
    intern_has_empty: bool,
    pub(super) alias_tiny: PagedVec<5>,
    pub(super) alias_med: PagedVec<7>,
    pub(super) alias_long: PagedVec<16>,
    alias_long_root: u32,
}

impl Default for PackedIndex {
    fn default() -> Self {
        Self {
            items: PagedVec::default(),
            items_root: ITEM_NONE,
            seen: PagedVec::default(),
            intern: PagedVec::default(),
            intern_has_empty: false,
            alias_tiny: PagedVec::default(),
            alias_med: PagedVec::default(),
            alias_long: PagedVec::default(),
            alias_long_root: ALIAS_NONE,
        }
    }
}

impl PackedIndex {
    pub(super) fn clear(&mut self) {
        self.items.clear();
        self.items_root = ITEM_NONE;
        self.seen.clear();
        self.intern.clear();
        self.intern_has_empty = false;
        self.alias_tiny.clear();
        self.alias_med.clear();
        self.alias_long.clear();
        self.alias_long_root = ALIAS_NONE;
    }

    #[cfg(test)]
    pub(super) const fn allocated_bytes(&self) -> usize {
        self.items
            .allocated_bytes()
            .saturating_add(self.seen.allocated_bytes())
            .saturating_add(self.intern.allocated_bytes())
            .saturating_add(self.alias_tiny.allocated_bytes())
            .saturating_add(self.alias_med.allocated_bytes())
            .saturating_add(self.alias_long.allocated_bytes())
    }

    #[cfg(test)]
    pub(super) fn visit_alloc_addrs(&self, visit: &mut impl FnMut(usize)) {
        self.items.visit_alloc_addrs(visit);
        self.seen.visit_alloc_addrs(visit);
        self.intern.visit_alloc_addrs(visit);
        self.alias_tiny.visit_alloc_addrs(visit);
        self.alias_med.visit_alloc_addrs(visit);
        self.alias_long.visit_alloc_addrs(visit);
    }

    pub(super) fn item_by_order(&self, order: usize) -> Option<PackedItem> {
        if order >= self.items.len() {
            return None;
        }
        Some(PackedItem::decode(self.items.get_raw(order)))
    }

    pub(super) fn lookup_seen(&self, digest: [u8; 16]) -> bool {
        let (bounds, count) = run_bounds(self.seen.len());
        for i in 0..count {
            let lo = bounds.get(i).copied().unwrap_or(0);
            let hi = bounds.get(i.saturating_add(1)).copied().unwrap_or(lo);
            if matches!(
                binary_search_run(&self.seen, lo, hi, |entry| Ok(entry.cmp(&digest))),
                Ok(Some(_))
            ) {
                return true;
            }
        }
        false
    }

    pub(super) fn insert_seen(&mut self, digest: [u8; 16]) -> Option<bool> {
        if self.lookup_seen(digest) {
            return Some(false);
        }
        self.seen.push_raw(digest)?;
        merge_trailing_runs(&mut self.seen, |a, b| Ok(a.cmp(&b))).ok()?;
        Some(true)
    }

    pub(super) fn contains_intern(
        &self,
        view: &mut SourceView<'_>,
        s: &str,
    ) -> Result<bool, SourceErr> {
        if s.is_empty() {
            return Ok(self.intern_has_empty);
        }
        let hint = str_hint_22(s);
        let (bounds, count) = run_bounds(self.intern.len());
        for i in 0..count {
            let lo = bounds.get(i).copied().unwrap_or(0);
            let hi = bounds.get(i.saturating_add(1)).copied().unwrap_or(lo);
            let found = binary_search_run(&self.intern, lo, hi, |raw| {
                let e = PackedIntern::decode(raw);
                match e.hint.cmp(&hint) {
                    Ordering::Equal => compare_token_to_str(view, e.pos, s),
                    ord @ (Ordering::Less | Ordering::Greater) => Ok(ord),
                }
            })?;
            if found.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn insert_intern(
        &mut self,
        view: &mut SourceView<'_>,
        s: &str,
        pos: u32,
        merge: &mut super::conversation_history_packed::InPlaceMergeState,
    ) -> Result<bool, SourceErr> {
        if merge.is_active() {
            merge.resume(&mut self.intern, |a, b| cmp_intern(view, a, b))?;
            return Ok(true);
        }
        if s.is_empty() {
            let was = self.intern_has_empty;
            self.intern_has_empty = true;
            return Ok(!was);
        }
        if self.contains_intern(view, s)? {
            return Ok(false);
        }
        let entry = PackedIntern {
            pos,
            hint: str_hint_22(s),
        }
        .encode()
        .ok_or(SourceErr::Invalid)?;
        self.intern.push_raw(entry).ok_or(SourceErr::Invalid)?;
        merge.resume(&mut self.intern, |a, b| cmp_intern(view, a, b))?;
        Ok(true)
    }

    pub(super) fn lookup_alias(
        &self,
        view: &mut SourceView<'_>,
        key: &str,
    ) -> Result<Option<AliasMatch>, SourceErr> {
        let Some((ktag, kbody)) = key_tag_and_body(key) else {
            return Ok(None);
        };
        if let Some(m) = self.lookup_alias_tiny(ktag, kbody) {
            return Ok(Some(m));
        }
        if let Some(m) = self.lookup_alias_med(view, ktag, kbody)? {
            return Ok(Some(m));
        }
        self.lookup_alias_long(view, ktag, kbody)
    }

    fn lookup_alias_tiny(&self, ktag: u8, kbody: &str) -> Option<AliasMatch> {
        if kbody.len() > 3 || kbody.is_empty() {
            return None;
        }
        let (bounds, count) = run_bounds(self.alias_tiny.len());
        for i in 0..count {
            let lo = bounds.get(i).copied().unwrap_or(0);
            let hi = bounds.get(i.saturating_add(1)).copied().unwrap_or(lo);
            if let Ok(Some(idx)) = binary_search_run(&self.alias_tiny, lo, hi, |raw| {
                let e = PackedAliasTiny::decode(raw);
                Ok(alias_key_tag(e.tags)
                    .cmp(&ktag)
                    .then_with(|| e.key_bytes().cmp(kbody.as_bytes())))
            }) {
                let e = PackedAliasTiny::decode(self.alias_tiny.get_raw(idx));
                let val = String::from_utf8(e.val_bytes().to_vec()).ok()?;
                return Some(AliasMatch::Inline { tags: e.tags, val });
            }
        }
        None
    }

    fn lookup_alias_med(
        &self,
        view: &mut SourceView<'_>,
        ktag: u8,
        kbody: &str,
    ) -> Result<Option<AliasMatch>, SourceErr> {
        let hint = u16::try_from(str_hint_22(kbody) & 0xfff).ok();
        if let Some(hit) = self.lookup_alias_run(view, (ktag, hint), kbody)? {
            return Ok(Some(hit));
        }
        self.lookup_alias_run(view, (ktag, None), kbody)
    }
    fn lookup_alias_run(
        &self,
        view: &mut SourceView<'_>,
        key: (u8, Option<u16>),
        kbody: &str,
    ) -> Result<Option<AliasMatch>, SourceErr> {
        let (bounds, count) = run_bounds(self.alias_med.len());
        for i in 0..count {
            let lo = bounds.get(i).copied().unwrap_or(0);
            let hi = bounds.get(i.saturating_add(1)).copied().unwrap_or(lo);
            if let Some(idx) = binary_search_run(&self.alias_med, lo, hi, |raw| {
                let e = PackedAliasMed::decode(raw);
                match (alias_key_tag(e.tags), e.hint).cmp(&key) {
                    Ordering::Equal => compare_token_to_str(view, e.key_pos, kbody),
                    ord @ (Ordering::Less | Ordering::Greater) => Ok(ord),
                }
            })? {
                let e = PackedAliasMed::decode(self.alias_med.get_raw(idx));
                return Ok(Some(AliasMatch::Source {
                    tags: e.tags,
                    val_pos: e.val_pos,
                }));
            }
        }
        Ok(None)
    }

    fn lookup_alias_long(
        &self,
        view: &mut SourceView<'_>,
        ktag: u8,
        kbody: &str,
    ) -> Result<Option<AliasMatch>, SourceErr> {
        let hint = str_hint_31(ktag, kbody);
        let mut cur = self.alias_long_root;
        while cur != ALIAS_NONE {
            let e =
                PackedAliasLong::decode(self.alias_long.get_raw(usize::try_from(cur).unwrap_or(0)));
            let ord = match alias_key_tag(e.tags)
                .cmp(&ktag)
                .then_with(|| e.hint.cmp(&hint))
            {
                Ordering::Equal => compare_token_to_str(view, e.key_pos, kbody)?,
                o @ (Ordering::Less | Ordering::Greater) => o,
            };
            match ord {
                Ordering::Equal => {
                    return Ok(Some(AliasMatch::Source {
                        tags: e.tags,
                        val_pos: e.val_pos,
                    }));
                }
                Ordering::Greater => cur = e.left,
                Ordering::Less => cur = e.right,
            }
        }
        Ok(None)
    }

    pub(super) fn insert_alias(
        &mut self,
        view: &mut SourceView<'_>,
        (key, val): (&str, &str),
        (key_pos, val_pos): (u32, u32),
        merge: &mut super::conversation_history_packed::InPlaceMergeState,
    ) -> Result<bool, SourceErr> {
        if merge.is_active() {
            merge.resume(&mut self.alias_med, |a, b| cmp_alias_med(view, a, b))?;
            return Ok(true);
        }
        if let Some(existing) = self.lookup_alias(view, key)? {
            let cur = existing.resolve_value(view, 4_096)?;
            return if cur == val {
                Ok(false)
            } else {
                Err(SourceErr::Invalid)
            };
        }
        let charge = key.len().saturating_add(val.len());
        let (tags, kbody, vbody) = alias_split_tags(key, val).ok_or(SourceErr::Invalid)?;
        if charge <= 7 {
            self.insert_alias_tiny(tags, kbody, vbody)?;
        } else if charge <= 17 {
            self.insert_alias_med(tags, key_pos, val_pos, kbody)?;
            merge.resume(&mut self.alias_med, |a, b| cmp_alias_med(view, a, b))?;
        } else {
            self.insert_alias_long(view, (tags, kbody), (key_pos, val_pos))?;
        }
        Ok(true)
    }

    fn insert_alias_tiny(&mut self, tags: u8, kbody: &str, vbody: &str) -> Result<(), SourceErr> {
        let mut bytes = [0_u8; 4];
        let kb = kbody.as_bytes();
        let vb = vbody.as_bytes();
        let k_len = u8::try_from(kb.len()).map_err(|_error| SourceErr::Invalid)?;
        let v_len = u8::try_from(vb.len()).map_err(|_error| SourceErr::Invalid)?;
        if let Some(dst) = bytes.get_mut(..kb.len()) {
            dst.copy_from_slice(kb);
        }
        if let Some(dst) = bytes.get_mut(kb.len()..kb.len().saturating_add(vb.len())) {
            dst.copy_from_slice(vb);
        }
        let raw = PackedAliasTiny {
            tags,
            k_len,
            v_len,
            bytes,
        }
        .encode()
        .ok_or(SourceErr::Invalid)?;
        self.alias_tiny.push_raw(raw).ok_or(SourceErr::Invalid)?;
        merge_trailing_runs(&mut self.alias_tiny, |a, b| Ok(cmp_alias_tiny(a, b)))?;
        Ok(())
    }

    fn insert_alias_med(
        &mut self,
        tags: u8,
        key_pos: u32,
        val_pos: u32,
        key: &str,
    ) -> Result<(), SourceErr> {
        let raw = PackedAliasMed {
            hint: u16::try_from(str_hint_22(key) & 0xfff).ok(),
            key_pos,
            val_pos,
            tags,
        }
        .encode()
        .ok_or(SourceErr::Invalid)?;
        self.alias_med.push_raw(raw).ok_or(SourceErr::Invalid)?;

        Ok(())
    }

    fn insert_alias_long(
        &mut self,
        view: &mut SourceView<'_>,
        (tags, kbody): (u8, &str),
        (key_pos, val_pos): (u32, u32),
    ) -> Result<(), SourceErr> {
        if self.alias_long.len() >= MAX_LONG_ALIASES {
            return Err(SourceErr::Invalid);
        }
        let ktag = alias_key_tag(tags);
        let hint = str_hint_31(ktag, kbody);
        let mut path = [(0_u32, Dir::Left); 32];
        let mut depth = 0_usize;
        let mut cur = self.alias_long_root;
        while cur != ALIAS_NONE {
            let e =
                PackedAliasLong::decode(self.alias_long.get_raw(usize::try_from(cur).unwrap_or(0)));
            let ord = match alias_key_tag(e.tags)
                .cmp(&ktag)
                .then_with(|| e.hint.cmp(&hint))
            {
                Ordering::Equal => compare_token_to_str(view, e.key_pos, kbody)?,
                o @ (Ordering::Less | Ordering::Greater) => o,
            };
            let (dir, next) = match ord {
                Ordering::Equal => return Err(SourceErr::Invalid),
                Ordering::Greater => (Dir::Left, e.left),
                Ordering::Less => (Dir::Right, e.right),
            };
            let slot = path.get_mut(depth).ok_or(SourceErr::Invalid)?;
            *slot = (cur, dir);
            depth = depth.saturating_add(1);
            cur = next;
        }
        let raw = PackedAliasLong {
            key_pos,
            val_pos,
            tags,
            left: ALIAS_NONE,
            right: ALIAS_NONE,
            balance: 0,
            hint,
        }
        .encode()
        .ok_or(SourceErr::Invalid)?;
        let idx = self.alias_long.push_raw(raw).ok_or(SourceErr::Invalid)?;
        let new_node = u32::try_from(idx).map_err(|_error| SourceErr::Invalid)?;
        avl_rebalance_up(
            &mut self.alias_long,
            &mut self.alias_long_root,
            path.get(..depth).unwrap_or(&[]),
            new_node,
        );
        Ok(())
    }

    pub(super) fn lookup_item(
        &self,
        view: &mut SourceView<'_>,
        key: ItemLookupKey<'_>,
    ) -> Result<Option<ItemMatch>, SourceErr> {
        let hint = item_hint(key.anchor, key.slot);
        let mut cur = self.items_root;
        while cur != ITEM_NONE {
            let item = PackedItem::decode(self.items.get_raw(usize::try_from(cur).unwrap_or(0)));
            let ord = cmp_item_key(view, &item, key, hint)?;
            match ord {
                Ordering::Equal => return Ok(Some((cur, item))),
                Ordering::Greater => cur = item.left,
                Ordering::Less => cur = item.right,
            }
        }
        Ok(None)
    }

    pub(super) fn upsert_item(
        &mut self,
        view: &mut SourceView<'_>,
        anchor: &str,
        mut next_item: PackedItem,
    ) -> Result<u32, SourceErr> {
        let key = ItemLookupKey {
            role: next_item.role,
            anchor_prefix: next_item.anchor_prefix,
            anchor,
            slot: next_item.slot,
        };
        let hint = item_hint(anchor, key.slot);
        next_item.sort_hint = hint;
        let mut path = [(0_u32, Dir::Left); 32];
        let mut depth = 0_usize;
        let mut cur = self.items_root;
        while cur != ITEM_NONE {
            let mut existing =
                PackedItem::decode(self.items.get_raw(usize::try_from(cur).unwrap_or(0)));
            let ord =
                cmp_item_key_with_pos(view, &existing, key, hint, Some(next_item.anchor_pos))?;
            match ord {
                Ordering::Equal => {
                    existing.digest = next_item.digest;
                    existing.revision = next_item.revision;
                    existing.raw_start = next_item.raw_start;
                    existing.raw_len_minus_1 = next_item.raw_len_minus_1;
                    existing.owner_pos = next_item.owner_pos;
                    existing.owner_absent = next_item.owner_absent;
                    let raw = existing.encode().ok_or(SourceErr::Invalid)?;
                    self.items.set_raw(usize::try_from(cur).unwrap_or(0), raw);
                    return Ok(cur);
                }
                Ordering::Greater => {
                    let slot = path.get_mut(depth).ok_or(SourceErr::Invalid)?;
                    *slot = (cur, Dir::Left);
                    depth = depth.saturating_add(1);
                    cur = existing.left;
                }
                Ordering::Less => {
                    let slot = path.get_mut(depth).ok_or(SourceErr::Invalid)?;
                    *slot = (cur, Dir::Right);
                    depth = depth.saturating_add(1);
                    cur = existing.right;
                }
            }
        }
        self.append_item(next_item, path.get(..depth).unwrap_or(&[]))
    }
    fn append_item(
        &mut self,
        mut next_item: PackedItem,
        path: &[(u32, Dir)],
    ) -> Result<u32, SourceErr> {
        if self.items.len() >= MAX_PACKED_ITEMS {
            return Err(SourceErr::Invalid);
        }
        next_item.left = ITEM_NONE;
        next_item.right = ITEM_NONE;
        next_item.balance = 0;
        let raw = next_item.encode().ok_or(SourceErr::Invalid)?;
        let idx = self.items.push_raw(raw).ok_or(SourceErr::Invalid)?;
        let new_node = u32::try_from(idx).map_err(|_error| SourceErr::Invalid)?;
        avl_rebalance_up(&mut self.items, &mut self.items_root, path, new_node);
        Ok(new_node)
    }
}

fn cmp_item_key(
    view: &mut SourceView<'_>,
    existing: &PackedItem,
    key: ItemLookupKey<'_>,
    hint: u32,
) -> Result<Ordering, SourceErr> {
    cmp_item_key_with_pos(view, existing, key, hint, None)
}

fn cmp_item_key_with_pos(
    view: &mut SourceView<'_>,
    existing: &PackedItem,
    key: ItemLookupKey<'_>,
    hint: u32,
    key_pos: Option<u32>,
) -> Result<Ordering, SourceErr> {
    let prefix_ord = existing
        .role
        .cmp(&key.role)
        .then_with(|| existing.anchor_prefix.cmp(&key.anchor_prefix))
        .then_with(|| existing.sort_hint.cmp(&hint));
    if prefix_ord != Ordering::Equal {
        return Ok(prefix_ord);
    }
    let anchor_ord = if key_pos.is_some_and(|p| p == existing.anchor_pos) {
        Ordering::Equal
    } else {
        compare_token_to_str(view, existing.anchor_pos, key.anchor)?
    };
    Ok(anchor_ord.then_with(|| existing.slot.cmp(&key.slot)))
}

fn cmp_intern(
    view: &mut SourceView<'_>,
    a_raw: [u8; 6],
    b_raw: [u8; 6],
) -> Result<Ordering, SourceErr> {
    let a = PackedIntern::decode(a_raw);
    let b = PackedIntern::decode(b_raw);
    match a.hint.cmp(&b.hint) {
        Ordering::Equal => compare_tokens(view, a.pos, b.pos),
        ord @ (Ordering::Less | Ordering::Greater) => Ok(ord),
    }
}

fn cmp_alias_tiny(a_raw: [u8; 5], b_raw: [u8; 5]) -> Ordering {
    let a = PackedAliasTiny::decode(a_raw);
    let b = PackedAliasTiny::decode(b_raw);
    alias_key_tag(a.tags)
        .cmp(&alias_key_tag(b.tags))
        .then_with(|| a.key_bytes().cmp(b.key_bytes()))
}

fn cmp_alias_med(
    view: &mut SourceView<'_>,
    a_raw: [u8; 7],
    b_raw: [u8; 7],
) -> Result<Ordering, SourceErr> {
    let a = PackedAliasMed::decode(a_raw);
    let b = PackedAliasMed::decode(b_raw);
    match (alias_key_tag(a.tags), a.hint).cmp(&(alias_key_tag(b.tags), b.hint)) {
        Ordering::Equal => compare_tokens(view, a.key_pos, b.key_pos),
        ord @ (Ordering::Less | Ordering::Greater) => Ok(ord),
    }
}
