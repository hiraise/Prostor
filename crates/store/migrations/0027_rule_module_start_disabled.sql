-- A shipped module that starts disabled wherever the set attaches (AUT-076, D-048's revisit):
-- the kanban pull rule arrives off, so it does not fight the Rust behavior it will replace.
-- Only attach reads the flag; the per-project toggle stays the project's own choice.
alter table rule_modules add column start_disabled boolean not null default false;
