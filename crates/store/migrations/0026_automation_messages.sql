-- The message catalogs of a rule set (AUT-057's mechanism, step 2.3b-3): one map of
-- language → key → text, shipped with the package and edited with it. `i18n(key, params)`
-- reads it in the instance language.
alter table rule_sets add column messages jsonb not null default '{}'::jsonb;
