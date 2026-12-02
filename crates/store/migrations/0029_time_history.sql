-- Time entries in the history (TIME-034, step 2.4): logging is a stream item of its own; an
-- edit, a deletion and a restoration are kept for the entry's own history and automation (2.4b).
-- The record names its entry, as a comment record names its comment (HIST-006).
alter table issue_history
    add column entry_id bigint references time_entries (id) on delete cascade;
create index issue_history_entry_idx on issue_history (entry_id) where entry_id is not null;
alter table issue_history drop constraint issue_history_kind_check;
alter table issue_history add constraint issue_history_kind_check check (kind in (
    'created', 'summary', 'description', 'field', 'project', 'tags', 'visibility',
    'resolved', 'reopened', 'deleted',
    'comment', 'comment_edited', 'comment_deleted', 'comment_restored',
    'attachments', 'links', 'boards',
    'time_added', 'time_edited', 'time_deleted', 'time_restored'));
alter table issue_history add constraint issue_history_entry_check check (
    (kind in ('time_added', 'time_edited', 'time_deleted', 'time_restored'))
    = (entry_id is not null));
