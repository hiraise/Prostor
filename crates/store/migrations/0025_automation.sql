-- Automation packages (step 2.3 §3): rule sets with their modules and per-project state, set
-- settings with write-only secrets, the rule log, and the scheduler tables of the later parts.
-- The system automation user (AUT-016) is a third built-in account.

alter table users
    drop constraint users_builtin_check,
    add constraint users_builtin_check check (builtin in ('admin', 'guest', 'automation'));

create table rule_sets (
    id bigserial primary key,
    machine_name text not null unique,
    title text not null,
    -- True for a shipped set (domain::automation::builtin): local rows override the definition.
    built_in boolean not null default false,
    auto_attach boolean not null default false,
    -- The declared settings (AUT-054): an array of domain::automation::SettingDecl.
    settings_decl jsonb not null default '[]',
    created_by bigint not null references users (id),
    created_at timestamptz not null default now(),
    updated_by bigint not null references users (id),
    updated_at timestamptz not null default now(),
    -- Digest of the shipped definition; differs from the current one when locally overridden.
    shipped_digest text
);

create table rule_modules (
    id bigserial primary key,
    rule_set_id bigint not null references rule_sets (id) on delete cascade,
    name text not null,
    kind text not null check (kind in ('on-change', 'on-schedule', 'action', 'state-machine',
                                        'helper')),
    -- The shipped text of a built-in module; the only text of a custom one.
    text text not null,
    -- The local text that wins over `text` in a built-in module (AUT-029).
    override_text text,
    updated_by bigint not null references users (id),
    updated_at timestamptz not null default now(),
    unique (rule_set_id, name)
);

-- Attach (AUT-020): one set in many projects.
create table rule_set_projects (
    rule_set_id bigint not null references rule_sets (id) on delete cascade,
    project_id bigint not null references projects (id) on delete cascade,
    attached_by bigint not null references users (id),
    attached_at timestamptz not null default now(),
    primary key (rule_set_id, project_id)
);

create index rule_set_projects_set_idx on rule_set_projects (rule_set_id);

-- The per-project state of one module: the local toggle (AUT-020) and the on-change order
-- (AUT-026). Rows are made by attach; `position` is a dense rank over on-change modules only,
-- null meaning the default order.
create table rule_module_projects (
    project_id bigint not null references projects (id) on delete cascade,
    module_id bigint not null references rule_modules (id) on delete cascade,
    enabled boolean not null default true,
    position integer,
    primary key (project_id, module_id)
);

create index rule_module_projects_module_idx on rule_module_projects (module_id);

-- Set settings (AUT-054): global rows have a null project (so no composite primary key —
-- Postgres would make the column NOT NULL); one key per scope instead. A secret is sealed on
-- write and never selected back.
create table rule_settings (
    id bigserial primary key,
    rule_set_id bigint not null references rule_sets (id) on delete cascade,
    project_id bigint references projects (id) on delete cascade,
    key text not null,
    value jsonb not null,
    secret_text bytea
);

create unique index rule_settings_global_key on rule_settings (rule_set_id, key)
    where project_id is null;

create unique index rule_settings_project_key on rule_settings (rule_set_id, project_id, key)
    where project_id is not null;

-- What rules printed (AUT-115), newest first per module, trimmed to the newest 500.
create table rule_log (
    id bigserial primary key,
    rule_set_id bigint not null references rule_sets (id) on delete cascade,
    module_id bigint not null references rule_modules (id) on delete cascade,
    project_id bigint references projects (id) on delete cascade,
    level text not null check (level in ('error', 'warn', 'info')),
    message text not null,
    created_at timestamptz not null default now()
);

create index rule_log_module_idx on rule_log (module_id, id desc);
create index rule_log_set_idx on rule_log (rule_set_id, id desc);

-- The scheduler's pace (AUT-005): one row per scheduled module and attached project.
create table scheduled_runs (
    module_id bigint not null references rule_modules (id) on delete cascade,
    project_id bigint not null references projects (id) on delete cascade,
    next_run_at timestamptz not null,
    last_run_at timestamptz,
    last_state text not null default 'idle',
    primary key (module_id, project_id)
);

create index scheduled_runs_due_idx on scheduled_runs (next_run_at);

-- Timed transitions of state machines (AUT-011): one timer per module, issue and transition.
create table rule_timers (
    id bigserial primary key,
    module_id bigint not null references rule_modules (id) on delete cascade,
    project_id bigint not null references projects (id) on delete cascade,
    issue_id bigint not null references issues (id) on delete cascade,
    transition text not null,
    fire_at timestamptz not null,
    unique (module_id, issue_id, transition)
);

create index rule_timers_due_idx on rule_timers (fire_at);

-- The automation account joins no team (AUT-016): team sizes leave it out.
create or replace function team_size(team bigint) returns bigint language sql stable as $$
    select case
        when exists (select 1 from team_groups t join groups g on g.id = t.group_id
                     where t.team_id = team and g.builtin = 'everyone')
            then (select count(*) from users where deleted_at is null)
        else (select count(*) from (
                select m.user_id from group_members m where m.group_id = team
                union
                select m.user_id from team_groups t join group_members m on m.group_id = t.group_id
                where t.team_id = team
                union
                select u.id from users u
                where u.deleted_at is null and u.builtin not in ('guest', 'automation')
                  and exists (select 1 from team_groups t join groups g on g.id = t.group_id
                              where t.team_id = team and g.builtin = 'all_members')
              ) members)
    end
$$;
