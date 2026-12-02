-- Time tracking (step 2.4, D-077): the tracking settings of a project, the lists a time entry
-- may carry, the entries with their values, and the drafts of the log-time form. Entries are the
-- truth: a spent-time field only mirrors the sum of an issue's live entries.

-- The tracking settings of a project (TIME-009…TIME-013).
create table project_time_tracking (
    project_id bigint primary key references projects (id) on delete cascade,
    enabled boolean not null,
    -- No foreign key, as values have none (D-029): a field that goes leaves an empty slot.
    estimation_field_id bigint,
    spent_field_id bigint,
    -- The `time.setup` that runs, if any.
    setup_job_id bigint references jobs (id) on delete set null
);
create index project_time_tracking_setup_job_idx on project_time_tracking (setup_job_id)
    where setup_job_id is not null;

-- The lists an entry may carry (TIME-017…TIME-021): one global catalog; `work_type` is built in
-- and is never archived, deleted or detached.
create table time_attributes (
    id bigint generated always as identity primary key,
    name text not null,                -- 1–100 characters, one line, unique ignoring case
    builtin text unique,               -- 'work_type'
    archived_at timestamptz,
    created_at timestamptz not null default now(),
    version integer not null default 1
);
create unique index time_attributes_name_key on time_attributes (lower(name));

-- The values of a list: global, or this project's own.
create table time_attribute_values (
    id bigint generated always as identity primary key,
    attribute_id bigint not null references time_attributes (id) on delete cascade,
    project_id bigint references projects (id) on delete cascade,  -- null: global; set: this project's own
    name text not null,
    color smallint not null,           -- the value palette of FLD-044, 0–11
    rank text collate "C" not null,    -- manual order (domain::rank), global values only
    archived_at timestamptz
);
-- One name per list and scope, ignoring case: an expression, so an index, not a constraint.
create unique index time_attribute_values_name_key on time_attribute_values
    (attribute_id, project_id, lower(name)) nulls not distinct;
create index time_attribute_values_project_idx on time_attribute_values (project_id);

-- The lists a project offers; its own values need no row here.
create table project_time_attributes (
    project_id bigint not null references projects (id) on delete cascade,
    attribute_id bigint not null references time_attributes (id) on delete cascade,
    rank text collate "C" not null,
    primary key (project_id, attribute_id)
);
create index project_time_attributes_attribute_idx on project_time_attributes (attribute_id);

-- The global values a project offers.
create table project_time_values (
    project_id bigint not null references projects (id) on delete cascade,
    value_id bigint not null references time_attribute_values (id) on delete cascade,
    primary key (project_id, value_id)
);
create index project_time_values_value_idx on project_time_values (value_id);

-- Time entries (TIME-014, TIME-027…TIME-033). Deleting is soft: a deleted entry leaves the sums
-- and stays for the stream; the purge comes with the trash (2.11).
create table time_entries (
    id bigint generated always as identity primary key,
    project_id bigint not null references projects (id),
    issue_id bigint not null references issues (id) on delete cascade,
    author_id bigint not null references users (id),   -- whose time it is
    creator_id bigint not null references users (id),  -- who logged it
    date date not null,                                -- the author's calendar day
    minutes integer not null check (minutes > 0),
    type_id bigint references time_attribute_values (id),
    kind text not null default 'work' check (kind in ('work', 'balance')),  -- 'balance': an opening balance
    description text,
    html text not null,
    mentioned_users bigint[] not null default '{}',
    issue_tokens text[] not null default '{}',
    render_version smallint not null,
    description_doc tsvector generated always as
        (to_tsvector('prostor_text', coalesce(description, ''))) stored,   -- the form of 0010_text_search.sql
    origin text not null,              -- the history origins: web, api, system, rule
    created_at timestamptz not null default now(),
    updated_at timestamptz,
    deleted_at timestamptz,
    deleted_by bigint references users (id),
    version integer not null default 1
);
-- Whole, not only the live rows: the listing carries deleted entries as placeholders, and
-- the foreign key's cascade from issues looks every row up by the issue.
create index time_entries_issue_idx on time_entries (issue_id);
create index time_entries_author_date_idx on time_entries (author_id, date) where deleted_at is null;
create index time_entries_project_date_idx on time_entries (project_id, date) where deleted_at is null;
create index time_entries_type_idx on time_entries (type_id) where deleted_at is null;
create index time_entries_doc_idx on time_entries using gin (description_doc);
create index time_entries_tokens_idx on time_entries using gin (issue_tokens);

-- The lists an entry carries, one value per list.
create table time_entry_values (
    entry_id bigint not null references time_entries (id) on delete cascade,
    attribute_id bigint not null references time_attributes (id) on delete cascade,
    value_id bigint not null references time_attribute_values (id) on delete cascade,
    primary key (entry_id, attribute_id)
);
create index time_entry_values_attribute_idx on time_entry_values (attribute_id);
create index time_entry_values_value_idx on time_entry_values (value_id);

-- The log-time form, one draft per person and issue.
create table time_entry_drafts (
    id bigint generated always as identity primary key,
    user_id bigint not null references users (id) on delete cascade,
    issue_id bigint not null references issues (id) on delete cascade,
    records jsonb not null,
    updated_at timestamptz not null,
    unique (user_id, issue_id)
);
