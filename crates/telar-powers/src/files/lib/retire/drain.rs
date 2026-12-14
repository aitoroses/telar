use super::RetireError::{self, Conflict, Deferred};
use super::census::{
    Census, Ident, Node, OVERFLOW, Pinned, TAG, changed, errno, open_dir, open_tag, sorted_names,
};
use super::intent::{
    Authority, COMPLETE, CONFLICT, DETACHED, DRAINED, Entry, Intent, PREPARED, RECHECKED, TREE,
    name as intent_name, stop,
};
use super::{Checked, Reclaimed, RetireScope, RetireSelection, open_root, slot_name};
use rustix::fs::{AtFlags, FileType, RenameFlags, fsync, renameat_with};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::fd::OwnedFd;

type Opened = (Pinned, Option<Pinned>);
const SUBSTITUTED: RetireError = Conflict("another tree or tag stands in the private slot");
const MOVED: RetireError = Deferred("the source path changed");

#[derive(Debug)]
pub(super) struct Work {
    pub(super) scope: RetireScope,
    pub(super) intent: Intent,
}

struct Drain<'run> {
    known: BTreeMap<(Ident, OsString), Node>,
    unlinked: BTreeMap<Ident, u64>,
    tag: Ident,
    removed: &'run mut u64,
    work: &'run Work,
}

struct Frame(OwnedFd, Ident, OsString, Vec<OsString>);

impl Work {
    pub(super) fn detach(&mut self, selection: &RetireSelection, slot: &Pinned) -> Checked<()> {
        let (parent, leaf, name) = selection
            .seen
            .chain
            .ends(&selection.scope.target.relative)?;
        if let Err(err) = self.ready(selection, slot, name) {
            return self.abort(err);
        }
        if renameat_with(&parent.0, name, &slot.0, TREE, RenameFlags::NOREPLACE).is_err() {
            return self.abort(Deferred("the move into the private slot failed"));
        }
        let moved = self.tagged(open_dir(&slot.0, OsStr::new(TREE), leaf.1.mount)?);
        self.proven(moved)?;
        fsync(&parent.0)
            .and_then(|()| fsync(&slot.0))
            .map_err(errno)?;
        self.intent.advance(&self.scope, DETACHED).map(drop)
    }

    fn abort(&mut self, err: RetireError) -> Checked<()> {
        self.intent.advance(&self.scope, COMPLETE)?;
        self.clean().and(Err(err))
    }

    fn proven<T>(&mut self, found: Checked<T>) -> Checked<T> {
        if found.as_ref().err() == Some(&SUBSTITUTED) {
            self.intent.advance(&self.scope, CONFLICT)?;
        }
        found
    }

    fn ready(&self, selection: &RetireSelection, slot: &Pinned, name: &str) -> Checked<()> {
        let authority = self.intent.authority(&self.scope)?;
        fsync(&authority.private).map_err(errno)?;
        let created = selection.seen.chain.private.is_none();
        selection.current(created.then(|| Node::of(&authority.private)).transpose()?)?;
        stop(RECHECKED);
        if Node::of(&slot.0)? != slot.1 || !sorted_names(&slot.0)?.is_empty() {
            return Err(Deferred("the private slot changed"));
        }
        let ([.., leaf, tag, _, _], [mount, _]) =
            (self.intent.header.ids, self.intent.header.mounts);
        let source = open_dir(&self.parent()?.0, OsStr::new(name), mount)?;
        let source = source.filter(|it| it.1.ident == leaf).ok_or(MOVED)?;
        if open_tag(&source.0, mount)?.1.ident != tag {
            return Err(MOVED);
        }
        self.intent.held(&self.scope, PREPARED).map(drop)
    }

    fn parent(&self) -> Checked<Pinned> {
        let ([.., parent_id, _, _, _, _], [mount, _]) =
            (self.intent.header.ids, self.intent.header.mounts);
        let mut parent = open_root(&self.scope.out)?;
        let relative = &self.scope.target.relative;
        let dirs = relative.rsplit_once('/').map_or("", |(dirs, _)| dirs);
        for part in dirs.split('/').filter(|part| !part.is_empty()) {
            parent = open_dir(&parent.0, OsStr::new(part), mount)?.ok_or(MOVED)?;
        }
        (parent.1.ident == parent_id).then_some(parent).ok_or(MOVED)
    }

    pub(super) fn finish(mut self) -> Reclaimed {
        let mut removed_bytes = 0;
        match self.complete(&mut removed_bytes) {
            Ok(()) => Reclaimed::Complete { removed_bytes },
            Err(error) => Reclaimed::Partial {
                removed_bytes,
                error,
            },
        }
    }

    fn complete(&mut self, removed: &mut u64) -> Checked<()> {
        self.intent.sync()?;
        loop {
            match self.intent.phase {
                PREPARED => self.promote()?,
                DETACHED => self.drain(removed)?,
                DRAINED => self.remove_tree(removed)?,
                COMPLETE => return self.clean(),
                _ => return Err(Conflict("the operation recorded a conflict")),
            }
        }
    }

    fn open(&self, authority: &Authority) -> Checked<Opened> {
        let ([.., slot_id, _], [mount, _]) = (self.intent.header.ids, self.intent.header.mounts);
        let name = slot_name(&self.scope.target.operation);
        let slot = open_dir(&authority.out, &name, mount)?.filter(|it| it.1.ident == slot_id);
        let slot = slot.ok_or(Deferred("the private slot is missing or replaced"))?;
        let tree = open_dir(&slot.0, OsStr::new(TREE), mount)?;
        Ok((slot, tree))
    }

    fn tagged(&self, tree: Option<Pinned>) -> Checked<(Pinned, Node)> {
        let ([.., leaf_id, tag_id, _, _], [mount, _]) =
            (self.intent.header.ids, self.intent.header.mounts);
        let tree = tree.ok_or(Deferred("the retired tree is missing"))?;
        let tag = (tree.1.ident == leaf_id).then(|| open_tag(&tree.0, mount));
        match tag {
            Some(Ok((_, tag))) if tag.ident == tag_id => Ok((tree, tag)),
            Some(Err(err)) => Err(err),
            Some(Ok(_)) | None => Err(SUBSTITUTED),
        }
    }

    fn promote(&mut self) -> Checked<()> {
        let authority = self.intent.authority(&self.scope)?;
        let (slot, tree) = self.open(&authority)?;
        self.tagged(tree)?;
        let parent = self.parent()?;
        fsync(&parent.0)
            .and_then(|()| fsync(&slot.0))
            .map_err(errno)?;
        self.intent.advance(&self.scope, DETACHED).map(drop)
    }

    pub(super) fn drain(&mut self, removed: &mut u64) -> Checked<()> {
        let authority = self.intent.authority(&self.scope)?;
        let found = self.tagged(self.open(&authority)?.1);
        let ((tree, node), tag) = self.proven(found)?;
        let census = Census::take(&tree, node, tag)?;
        self.walk(census, &(tree, node), tag.ident, removed)
    }

    pub(super) fn walk(
        &mut self,
        census: Census,
        tree: &Pinned,
        tag: Ident,
        removed: &mut u64,
    ) -> Checked<()> {
        let known = census.entries.into_iter();
        Drain {
            known: known.map(|(dir, name, node)| ((dir, name), node)).collect(),
            unlinked: BTreeMap::new(),
            tag,
            removed,
            work: self,
        }
        .run(&tree.0, tree.1.ident)?;
        fsync(&tree.0).map_err(errno)?;
        self.intent.advance(&self.scope, DRAINED).map(drop)
    }

    pub(super) fn remove_tree(&mut self, removed: &mut u64) -> Checked<()> {
        let authority = self.intent.authority(&self.scope)?;
        let ([.., leaf_id, tag_id, _, _], [mount, _]) =
            (self.intent.header.ids, self.intent.header.mounts);
        let (slot, tree) = self.open(&authority)?;
        if let Some((tree, node)) = tree {
            let names = sorted_names(&tree)?;
            if node.ident != leaf_id || names.iter().any(|name| name != TAG) {
                return Err(Deferred("the drained tree changed"));
            }
            if !names.is_empty() {
                let tag = Some(open_tag(&tree, mount)?.1).filter(|it| it.ident == tag_id);
                let tag = tag.ok_or(Deferred("another tag stands in the drained tree"))?;
                let total = removed.checked_add(tag.size).ok_or(OVERFLOW)?;
                self.unlink(
                    (&tree, OsStr::new(TAG), tag_id),
                    AtFlags::empty(),
                    Some(tag),
                )?;
                *removed = total;
                fsync(&tree).map_err(errno)?;
            }
            drop(tree);
            let at = (&slot.0, OsStr::new(TREE), leaf_id);
            self.unlink(at, AtFlags::REMOVEDIR, None)?;
        }
        fsync(&slot.0).map_err(errno)?;
        self.intent.advance(&self.scope, COMPLETE).map(drop)
    }

    pub(super) fn clean(&self) -> Checked<()> {
        let authority = self.intent.authority(&self.scope)?;
        let (ids, [mount, _]) = (self.intent.header.ids, self.intent.header.mounts);
        let ([.., slot_id, _], name) = (ids, slot_name(&self.scope.target.operation));
        if let Some((slot, node)) = open_dir(&authority.out, &name, mount)? {
            if node.ident != slot_id || !sorted_names(&slot)?.is_empty() {
                return Err(Deferred("the private slot is not empty"));
            }
            let at = (&authority.out, name.as_os_str(), slot_id);
            self.unlink(at, AtFlags::REMOVEDIR, None)?;
        }
        fsync(&authority.out).map_err(errno)?;
        let (name, [.., intent_id]) = (intent_name(&self.scope.target.operation, "intent"), ids);
        self.unlink(
            (&authority.private, &name, intent_id),
            AtFlags::empty(),
            None,
        )?;
        fsync(&authority.private).map_err(errno)
    }

    fn unlink(&self, at: Entry<'_>, flags: AtFlags, file: Option<Node>) -> Checked<()> {
        self.intent.unlink(&self.scope, at, flags, file)
    }
}

impl Drain<'_> {
    fn run(&mut self, top: &OwnedFd, ident: Ident) -> Checked<()> {
        let mut names = sorted_names(top)?;
        let mut stack: Vec<Frame> = Vec::new();
        loop {
            let (dir, parent, pending) = match stack.last_mut() {
                Some(Frame(fd, ident, _, names)) => (&*fd, *ident, names),
                None => (top, ident, &mut names),
            };
            if let Some(name) = pending.pop() {
                let next = self.visit(dir, parent, name)?;
                stack.extend(next);
            } else if let Some(done) = stack.pop() {
                let Frame(fd, ident, name, _) = done;
                fsync(&fd).map_err(errno)?;
                drop(fd);
                let dir = stack.last().map_or(top, |frame| &frame.0);
                self.remove((dir, &name, ident), AtFlags::REMOVEDIR, None)?;
            } else {
                return Ok(());
            }
        }
    }

    fn visit(&mut self, dir: &OwnedFd, parent: Ident, name: OsString) -> Checked<Option<Frame>> {
        let key = (parent, name);
        let expected = self.known.get(&key).map(|seen| {
            let gone = self.unlinked.get(&seen.ident).copied().unwrap_or(0);
            let links = seen.links.saturating_sub(gone);
            Node { links, ..*seen }
        });
        let (_, name) = key;
        let node = Node::at(dir, &name)?.filter(|node| Some(*node) == expected);
        let node = node.ok_or_else(changed)?;
        if FileType::from_raw_mode(node.mode) == FileType::Directory {
            let (fd, _) = open_dir(dir, &name, node.mount)?
                .filter(|it| it.1 == node)
                .ok_or_else(changed)?;
            let names = sorted_names(&fd)?;
            return Ok(Some(Frame(fd, node.ident, name, names)));
        }
        if node.ident != self.tag {
            self.remove((dir, &name, node.ident), AtFlags::empty(), Some(node))?;
            let count = self.unlinked.entry(node.ident).or_default();
            *count = count.saturating_add(1);
        }
        Ok(None)
    }

    fn remove(&mut self, at: Entry<'_>, flags: AtFlags, file: Option<Node>) -> Checked<()> {
        let size = file.map_or(0, |it| it.size);
        let total = self.removed.checked_add(size).ok_or(OVERFLOW)?;
        self.work.unlink(at, flags, file)?;
        *self.removed = total;
        Ok(())
    }
}
