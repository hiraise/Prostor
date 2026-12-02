//! The rights on time entries (ACC-040): pure checks over the person's [`Access`] and the
//! project the issue is in. Logging needs the issue visible and `time.create`, not
//! `issue.update`. Every writer also checks that the issue is visible and the project active.

use crate::ProjectId;
use crate::UserId;
use crate::access::Access;
use crate::access::permission::Permission;

/// Whether the person reads the entries of `author` on an issue of the project: `time.read`
/// there, or one's own entries with `time.create`.
pub fn may_read(access: &Access, project: ProjectId, author: UserId) -> bool {
    access.has_in(Permission::TimeRead, project)
        || (author == access.user() && access.has_in(Permission::TimeCreate, project))
}

/// Whether the person logs an entry of `author` on an issue of the project: `time.create` there
/// for oneself, and for another person with `time.create.other`.
pub fn may_add(access: &Access, project: ProjectId, author: UserId) -> bool {
    access.has_in(Permission::TimeCreate, project)
        && (author == access.user() || access.has_in(Permission::TimeCreateOther, project))
}

/// Whether the person edits or deletes an entry of `author` on an issue of the project:
/// `time.update.any` there, or one's own entry with `time.update.own`.
pub fn may_change(access: &Access, project: ProjectId, author: UserId) -> bool {
    access.has_in(Permission::TimeUpdateAny, project)
        || (author == access.user() && access.has_in(Permission::TimeUpdateOwn, project))
}

/// What the person may do with the entries of a project, whoever their author: the abilities
/// the project tab and an issue's time carry. Whether one entry in particular may be read,
/// logged or changed asks [`may_read`], [`may_add`] and [`may_change`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Abilities {
    /// Log entries for oneself.
    pub log: bool,
    /// Log entries for other people.
    pub log_for_others: bool,
    /// Read the entries of other people.
    pub read: bool,
    /// Edit and delete one's own entries.
    pub edit_own: bool,
    /// Edit and delete other people's entries.
    pub edit_any: bool,
}

impl Abilities {
    pub fn of(access: &Access, project: ProjectId) -> Self {
        Abilities {
            log: access.has_in(Permission::TimeCreate, project),
            log_for_others: access.has_in(Permission::TimeCreateOther, project),
            read: access.has_in(Permission::TimeRead, project),
            edit_own: access.has_in(Permission::TimeUpdateOwn, project),
            edit_any: access.has_in(Permission::TimeUpdateAny, project),
        }
    }
}
