import { jsx as _jsx, jsxs as _jsxs, Fragment as _Fragment } from "react/jsx-runtime";
import { Badge, Button, EmptyState, ErrorState, Fact, Group, Input, LastUpdated, NAV_AREA, PLUGIN_PAGE_AREA, Page, Row, ScrollArea, Select, Stat, StackedRow, Switch, Table, Tabs, Textarea, toast, useQuery, } from '@gents/ux-sdk';
import { useEffect, useState } from 'react';
// ---- logic: pure functions, tested by tests/page_*_test.mjs ----
// The settings spec. plugins/reviewer/spec.json holds the same object, and
// a plugin test keeps the two identical.
export const SPEC = {
    "max_repos": 16,
    "groups": [
        {
            "title": "Local changes",
            "fields": [
                {
                    "key": "local_include_uncommitted",
                    "type": "bool",
                    "default": true,
                    "label": "Include uncommitted edits in the working tree"
                },
                {
                    "key": "local_max_files",
                    "type": "int",
                    "min": 100,
                    "max": 100000,
                    "default": 20000,
                    "label": "Most files walked in a local working tree"
                },
                {
                    "key": "local_max_changed_files",
                    "type": "int",
                    "min": 1,
                    "max": 200,
                    "default": 120,
                    "label": "Most changed files in a local change"
                }
            ]
        },
        {
            "title": "Schedule",
            "fields": [
                {
                    "key": "check_minutes",
                    "type": "int",
                    "min": 1,
                    "max": 60,
                    "default": 5,
                    "label": "Check every (minutes)"
                },
                {
                    "key": "max_reviews",
                    "type": "int",
                    "min": 1,
                    "max": 5,
                    "default": 2,
                    "label": "Reviews at a time"
                },
                {
                    "key": "daily_review_limit",
                    "type": "int",
                    "min": 1,
                    "max": 500,
                    "default": 40,
                    "label": "Reviews started per day"
                },
                {
                    "key": "discover_pull_requests",
                    "type": "bool",
                    "default": false,
                    "label": "Also review open pull requests found on GitHub"
                }
            ]
        },
        {
            "title": "Posting",
            "fields": [
                {
                    "key": "auto_post",
                    "type": "bool",
                    "default": false,
                    "label": "Post automatically (master switch)"
                },
                {
                    "key": "autopost_request_changes",
                    "type": "bool",
                    "default": false,
                    "label": "Automatic posts may request changes"
                },
                {
                    "key": "auto_post_quality_holds",
                    "type": "bool",
                    "default": true,
                    "label": "Hold automatic posts that look unsound"
                },
                {
                    "key": "auto_max_inline_comments",
                    "type": "int",
                    "min": 0,
                    "max": 20,
                    "default": 5,
                    "label": "Inline comments an automatic post may carry"
                },
                {
                    "key": "auto_min_confidence",
                    "type": "number",
                    "min": 0.5,
                    "max": 1,
                    "default": 0.85,
                    "label": "Confidence an automatic post needs"
                },
                {
                    "key": "daily_post_limit",
                    "type": "int",
                    "min": 0,
                    "max": 100,
                    "default": 10,
                    "label": "Automatic posts per day"
                },
                {
                    "key": "post_clean_reviews",
                    "type": "bool",
                    "default": false,
                    "label": "Post automatically when there is nothing to raise"
                },
                {
                    "key": "request_changes_when",
                    "type": "enum",
                    "values": [
                        "blockers",
                        "never"
                    ],
                    "default": "blockers",
                    "label": "Request changes"
                },
                {
                    "key": "suggest_changes",
                    "type": "bool",
                    "default": false,
                    "label": "Add suggested changes to findings"
                }
            ]
        },
        {
            "title": "Authors",
            "fields": [
                {
                    "key": "trusted_author_org",
                    "type": "login",
                    "default": "",
                    "label": "Review only members of this organization"
                },
                {
                    "key": "trusted_author_teams",
                    "type": "list",
                    "item": "team",
                    "max_items": 20,
                    "default": [],
                    "label": "Only these teams of that organization"
                },
                {
                    "key": "skip_authors",
                    "type": "list",
                    "item": "login",
                    "max_items": 50,
                    "default": [],
                    "label": "Never review these authors"
                },
                {
                    "key": "skip_bot_authors",
                    "type": "bool",
                    "default": true,
                    "label": "Skip bot authors"
                }
            ]
        },
        {
            "title": "Skipping",
            "fields": [
                {
                    "key": "skip_drafts",
                    "type": "bool",
                    "default": true,
                    "label": "Skip draft pull requests"
                },
                {
                    "key": "skip_batch_prs",
                    "type": "bool",
                    "default": true,
                    "label": "Skip aggregate batch pull requests"
                },
                {
                    "key": "skip_approved",
                    "type": "enum",
                    "values": [
                        "any",
                        "owner",
                        "off"
                    ],
                    "default": "any",
                    "label": "Skip approved pull requests"
                },
                {
                    "key": "skip_merge_queue",
                    "type": "bool",
                    "default": true,
                    "label": "Skip pull requests in the merge queue"
                },
                {
                    "key": "skip_labels",
                    "type": "list",
                    "item": "text",
                    "max_items": 20,
                    "default": [
                        "no-review",
                        "skip-review"
                    ],
                    "label": "Skip labels"
                },
                {
                    "key": "skip_title_phrases",
                    "type": "list",
                    "item": "text",
                    "max_items": 20,
                    "default": [
                        "do not review",
                        "don't review"
                    ],
                    "label": "Skip title phrases"
                },
                {
                    "key": "generated_globs",
                    "type": "list",
                    "item": "glob",
                    "max_items": 60,
                    "default": [
                        "Cargo.lock",
                        "*.lock",
                        "package-lock.json",
                        "pnpm-lock.yaml",
                        "go.sum",
                        "vendor/**",
                        "**/vendor/**",
                        "**/*.snap",
                        "**/__snapshots__/**",
                        "*.schema.json",
                        "*.generated.*",
                        "*.pb.go",
                        "*.min.js"
                    ],
                    "label": "Generated or vendored files (globs)"
                }
            ]
        },
        {
            "title": "Findings",
            "fields": [
                {
                    "key": "max_candidates",
                    "type": "int",
                    "min": 1,
                    "max": 40,
                    "default": 20,
                    "label": "Candidates verified per review"
                },
                {
                    "key": "min_confidence",
                    "type": "number",
                    "min": 0.5,
                    "max": 1,
                    "default": 0.7,
                    "label": "Confidence a finding needs"
                },
                {
                    "key": "min_blocking_confidence",
                    "type": "number",
                    "min": 0.5,
                    "max": 1,
                    "default": 0.9,
                    "label": "Confidence a blocker needs"
                },
                {
                    "key": "max_inline_comments",
                    "type": "int",
                    "min": 1,
                    "max": 30,
                    "default": 7,
                    "label": "Inline comments per review"
                },
                {
                    "key": "max_also_noticed",
                    "type": "int",
                    "min": 0,
                    "max": 20,
                    "default": 5,
                    "label": "Also-noticed points per review"
                },
                {
                    "key": "confirm_findings",
                    "type": "bool",
                    "default": true,
                    "label": "Confirm blockers with a second verification"
                },
                {
                    "key": "max_escalations",
                    "type": "int",
                    "min": 0,
                    "max": 30,
                    "default": 14,
                    "label": "Second verifications per review"
                }
            ]
        },
        {
            "title": "Reading",
            "fields": [
                {
                    "key": "max_turns_find",
                    "type": "int",
                    "min": 2,
                    "max": 40,
                    "default": 24,
                    "label": "Turns: find"
                },
                {
                    "key": "max_turns_cross_check",
                    "type": "int",
                    "min": 2,
                    "max": 40,
                    "default": 14,
                    "label": "Turns: cross-check"
                },
                {
                    "key": "max_turns_second_look",
                    "type": "int",
                    "min": 2,
                    "max": 40,
                    "default": 10,
                    "label": "Turns: second look"
                },
                {
                    "key": "max_turns_audit",
                    "type": "int",
                    "min": 2,
                    "max": 40,
                    "default": 8,
                    "label": "Turns: audit"
                },
                {
                    "key": "max_turns_verify",
                    "type": "int",
                    "min": 2,
                    "max": 40,
                    "default": 12,
                    "label": "Turns: verify"
                },
                {
                    "key": "max_turns_triage",
                    "type": "int",
                    "min": 2,
                    "max": 40,
                    "default": 12,
                    "label": "Turns: triage"
                },
                {
                    "key": "max_turns_suggest",
                    "type": "int",
                    "min": 2,
                    "max": 40,
                    "default": 8,
                    "label": "Turns: suggest"
                },
                {
                    "key": "max_tool_calls_find",
                    "type": "int",
                    "min": 0,
                    "max": 200,
                    "default": 80,
                    "label": "Reads per slice: find"
                },
                {
                    "key": "max_tool_calls_cross_check",
                    "type": "int",
                    "min": 0,
                    "max": 200,
                    "default": 60,
                    "label": "Reads per slice: cross-check"
                },
                {
                    "key": "max_tool_calls_second_look",
                    "type": "int",
                    "min": 0,
                    "max": 200,
                    "default": 40,
                    "label": "Reads per slice: second look"
                },
                {
                    "key": "max_tool_calls_audit",
                    "type": "int",
                    "min": 0,
                    "max": 200,
                    "default": 30,
                    "label": "Reads per slice: audit"
                },
                {
                    "key": "max_tool_calls_verify",
                    "type": "int",
                    "min": 0,
                    "max": 200,
                    "default": 30,
                    "label": "Reads per candidate: verify"
                },
                {
                    "key": "max_tool_calls_triage",
                    "type": "int",
                    "min": 0,
                    "max": 200,
                    "default": 30,
                    "label": "Reads: triage"
                },
                {
                    "key": "max_tool_calls_suggest",
                    "type": "int",
                    "min": 0,
                    "max": 200,
                    "default": 20,
                    "label": "Reads: suggest"
                },
                {
                    "key": "max_tool_calls_per_review",
                    "type": "int",
                    "min": 10,
                    "max": 5000,
                    "default": 3000,
                    "label": "Reads per review"
                },
                {
                    "key": "max_coverage_nudges",
                    "type": "int",
                    "min": 0,
                    "max": 5,
                    "default": 2,
                    "label": "Times an incomplete reading is sent back"
                },
                {
                    "key": "cross_check_min_changed_lines",
                    "type": "int",
                    "min": 0,
                    "max": 100000,
                    "default": 0,
                    "label": "Changed lines before a cross-check"
                },
                {
                    "key": "second_look_min_changed_lines",
                    "type": "int",
                    "min": 0,
                    "max": 100000,
                    "default": 0,
                    "label": "Changed lines before a second look"
                },
                {
                    "key": "min_risk",
                    "type": "number",
                    "min": 0,
                    "max": 20,
                    "default": 12,
                    "label": "Risk score that earns an audit"
                },
                {
                    "key": "max_audits",
                    "type": "int",
                    "min": 0,
                    "max": 20,
                    "default": 10,
                    "label": "Audits per review"
                },
                {
                    "key": "slice_above_changed_lines",
                    "type": "int",
                    "min": 50,
                    "max": 100000,
                    "default": 400,
                    "label": "Slice a change above (changed lines)"
                },
                {
                    "key": "slice_max_changed_lines",
                    "type": "int",
                    "min": 50,
                    "max": 5000,
                    "default": 600,
                    "label": "Changed lines per slice"
                },
                {
                    "key": "slice_max_files",
                    "type": "int",
                    "min": 1,
                    "max": 50,
                    "default": 12,
                    "label": "Files per slice"
                },
                {
                    "key": "max_slices",
                    "type": "int",
                    "min": 1,
                    "max": 24,
                    "default": 12,
                    "label": "Slices per review"
                },
                {
                    "key": "max_changed_lines",
                    "type": "int",
                    "min": 100,
                    "max": 200000,
                    "default": 60000,
                    "label": "Largest change reviewed (changed lines)"
                },
                {
                    "key": "tool_max_bytes",
                    "type": "int",
                    "min": 4000,
                    "max": 100000,
                    "default": 40000,
                    "label": "Bytes per read"
                },
                {
                    "key": "max_rule_file_bytes",
                    "type": "int",
                    "min": 1000,
                    "max": 200000,
                    "default": 60000,
                    "label": "Bytes of house rules"
                }
            ]
        },
        {
            "title": "Re-reviews",
            "fields": [
                {
                    "key": "rereview_min_gap_minutes",
                    "type": "int",
                    "min": 0,
                    "max": 10080,
                    "default": 180,
                    "label": "Minutes between re-reviews"
                },
                {
                    "key": "rereview_max_per_day",
                    "type": "int",
                    "min": 0,
                    "max": 50,
                    "default": 4,
                    "label": "Re-reviews per pull request per day"
                },
                {
                    "key": "rereview_max_per_pr",
                    "type": "int",
                    "min": 0,
                    "max": 100,
                    "default": 5,
                    "label": "Re-reviews per pull request"
                },
                {
                    "key": "rereview_min_changed_lines",
                    "type": "int",
                    "min": 0,
                    "max": 10000,
                    "default": 1,
                    "label": "Changed lines that earn a re-review"
                }
            ]
        }
    ],
    "repo_fields": [
        {
            "key": "name",
            "type": "repo",
            "label": "Repository"
        },
        {
            "key": "local_paths",
            "type": "list",
            "item": "dir",
            "max_items": 8,
            "default": [],
            "label": "Local working trees of this repository to review before they are pushed (absolute folders you allowed for plugins)"
        },
        {
            "key": "local_base",
            "type": "text",
            "max_length": 200,
            "default": "",
            "label": "Base branch for local changes (empty: the repository's default branch)"
        },
        {
            "key": "scope",
            "type": "enum",
            "values": [
                "requested+mine",
                "mine",
                "requested",
                "all"
            ],
            "default": "requested+mine",
            "label": "Which pull requests"
        },
        {
            "key": "include_drafts",
            "type": "bool",
            "default": false,
            "label": "Include drafts"
        },
        {
            "key": "rereview_on_push",
            "type": "bool",
            "default": false,
            "label": "Re-review others' pull requests on push"
        },
        {
            "key": "autopost",
            "type": "enum",
            "values": [
                "off",
                "own",
                "all"
            ],
            "default": "off",
            "label": "Automatic posting"
        },
        {
            "key": "notes",
            "type": "text",
            "max_length": 4000,
            "default": "",
            "label": "Notes for the reviewer"
        },
        {
            "key": "rule_files",
            "type": "list",
            "item": "path",
            "max_items": 20,
            "default": [
                "AGENTS.md",
                "AGENT.md",
                ".cursorrules",
                ".windsurfrules",
                ".github/pull_request_template.md",
                "CONTRIBUTING.md"
            ],
            "label": "House-rule files (read from the base branch)"
        },
        {
            "key": "trusted_author_teams",
            "type": "list",
            "item": "team",
            "max_items": 20,
            "default": [],
            "label": "Also trust these teams of the repository owner"
        },
        {
            "key": "review_author_exceptions",
            "type": "exceptions",
            "max_items": 20,
            "default": [],
            "label": "Review these pull requests anyway (number:login)"
        }
    ]
};
// ---- end of spec ----
// Settings validation mirroring plugins/reviewer/source/config.rs: both read
// the spec, and a config this part accepts is one the plugin accepts.
export function globalFields(spec = SPEC) {
    return spec.groups.flatMap((g) => g.fields);
}
const bytes = (text) => new TextEncoder().encode(text).length;
const clone = (value) => JSON.parse(JSON.stringify(value));
export function validLogin(login) {
    return typeof login === 'string' && bytes(login) >= 1 && bytes(login) <= 39 && /^[A-Za-z0-9-]+$/.test(login) && !login.startsWith('-');
}
export function validRepo(repo) {
    if (typeof repo !== 'string')
        return false;
    const at = repo.indexOf('/');
    if (at < 0)
        return false;
    const owner = repo.slice(0, at);
    const name = repo.slice(at + 1);
    return validLogin(owner) && name.length >= 1 && name.length <= 100 && /^[A-Za-z0-9._-]+$/.test(name) && name !== '.' && name !== '..';
}
function validTeam(team) {
    return team.length >= 1 && team.length <= 100 && /^[a-z0-9-]+$/.test(team) && !team.startsWith('-');
}
function validPath(path) {
    return path.length > 0 && bytes(path) <= 200 && !path.startsWith('/') && !path.includes('\\') && path.split('/').every((p) => p !== '' && p !== '.' && p !== '..');
}
/** A local working tree: an absolute folder, never the filesystem root. */
export function validDir(path) {
    if (!path.startsWith('/') || path.length <= 1 || bytes(path) > 400 || path.includes('\\'))
        return false;
    return path.replace(/\/+$/, '').split('/').slice(1).every((p) => p !== '' && p !== '.' && p !== '..');
}
function checkItem(kind, item, key) {
    if (typeof item !== 'string')
        return `${key} holds a value that is not text`;
    const ok = kind === 'login' ? validLogin(item)
        : kind === 'team' ? validTeam(item)
            : kind === 'path' ? validPath(item)
                : kind === 'dir' ? validDir(item)
                    : kind === 'glob' ? item.length > 0 && bytes(item) <= 200 && !item.startsWith('/')
                        : item.trim() !== '' && bytes(item) <= 200;
    return ok ? null : `${key} holds ${JSON.stringify(item)}, which is not a valid ${kind}`;
}
const isText = (v) => typeof v === 'string';
const isList = (v) => Array.isArray(v);
const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
/** Why one value is refused for its field, or null. */
export function checkField(field, value, at = '') {
    const key = `${at}${field.key}`;
    switch (field.type) {
        case 'bool':
            return typeof value === 'boolean' ? null : `${key} must be true or false`;
        case 'int':
            if (!Number.isInteger(value))
                return `${key} must be a whole number`;
            return value < field.min || value > field.max ? `${key} must be between ${field.min} and ${field.max}` : null;
        case 'number':
            if (typeof value !== 'number' || !Number.isFinite(value))
                return `${key} must be a number`;
            return value < field.min || value > field.max ? `${key} must be between ${field.min} and ${field.max}` : null;
        case 'enum':
            if (!isText(value))
                return `${key} must be text`;
            return field.values.includes(value) ? null : `${key} must be one of ${field.values.join(', ')}`;
        case 'login':
            if (!isText(value))
                return `${key} must be text`;
            return value === '' || validLogin(value) ? null : `${key} is not a GitHub login`;
        case 'repo':
            if (!isText(value))
                return `${key} must be text`;
            return validRepo(value) ? null : `${key} ${JSON.stringify(value)} is not owner/name`;
        case 'text': {
            if (!isText(value))
                return `${key} must be text`;
            const max = field.max_length ?? 4000;
            return bytes(value) > max ? `${key} is longer than ${max} characters` : null;
        }
        case 'list': {
            if (!isList(value))
                return `${key} must be a list`;
            const max = field.max_items ?? 20;
            if (value.length > max)
                return `${key} holds more than ${max} items`;
            for (const item of value) {
                const why = checkItem(field.item ?? 'text', item, key);
                if (why)
                    return why;
            }
            const seen = value.map((v) => v.toLowerCase());
            return new Set(seen).size !== seen.length ? `${key} names an item twice` : null;
        }
        case 'exceptions': {
            if (!isList(value))
                return `${key} must be a list`;
            const max = field.max_items ?? 20;
            if (value.length > max)
                return `${key} holds more than ${max} items`;
            const seen = new Set();
            for (const item of value) {
                if (!isObject(item))
                    return `${key} items must be objects`;
                if (Object.keys(item).some((k) => k !== 'number' && k !== 'login'))
                    return `${key} items take only number and login`;
                if (!Number.isInteger(item.number) || item.number <= 0)
                    return `${key} needs a pull request number`;
                if (!validLogin(item.login))
                    return `${key} needs a GitHub login`;
                const entry = `${item.number}:${item.login.toLowerCase()}`;
                if (seen.has(entry))
                    return `${key} lists a pull request twice`;
                seen.add(entry);
            }
            return null;
        }
        default:
            return `${key} has an unknown type ${field.type}`;
    }
}
export function defaults(spec = SPEC) {
    return Object.fromEntries(globalFields(spec).map((f) => [f.key, clone(f.default)]));
}
export function repoDefaults(name = '', spec = SPEC) {
    const repo = { name };
    for (const f of spec.repo_fields)
        if (f.key !== 'name')
            repo[f.key] = clone(f.default);
    return repo;
}
/**
 * Validates a config object as the plugin does. Returns
 * {ok, error (first), errors: {path: message}, values, repos} where `values`
 * and `repos` have every default filled in. Unlike the plugin, it keeps
 * going after the first problem so the form can mark every field.
 */
export function validate(config, spec = SPEC) {
    const errors = {};
    const fail = (path, message) => {
        if (!(path in errors))
            errors[path] = message;
    };
    const values = defaults(spec);
    const repos = [];
    if (!isObject(config)) {
        fail('', 'the settings must be a JSON object');
        return finish(errors, values, repos);
    }
    const globals = new Map(globalFields(spec).map((f) => [f.key, f]));
    for (const [key, value] of Object.entries(config)) {
        if (key === 'repos')
            continue;
        const field = globals.get(key);
        if (!field) {
            fail(key, `unknown setting ${key}`);
            continue;
        }
        const why = checkField(field, value);
        if (why)
            fail(key, why);
        else
            values[key] = clone(value);
    }
    const listed = config.repos ?? [];
    if (!isList(listed))
        fail('repos', 'repos must be a list');
    else {
        if (listed.length > spec.max_repos)
            fail('repos', `at most ${spec.max_repos} repositories`);
        const fields = new Map(spec.repo_fields.map((f) => [f.key, f]));
        listed.forEach((entry, index) => {
            const base = `repos.${index}`;
            if (!isObject(entry))
                return fail(base, 'each repository must be an object');
            if (!isText(entry.name))
                return fail(`${base}.name`, 'each repository needs a name');
            const name = entry.name.toLowerCase();
            const at = `repos.${name}.`;
            const repo = repoDefaults(name, spec);
            for (const [key, value] of Object.entries(entry)) {
                const field = fields.get(key);
                if (!field) {
                    fail(`${base}.${key}`, `unknown setting ${at}${key}`);
                    continue;
                }
                const why = checkField(field, value, at);
                if (why)
                    fail(`${base}.${key}`, why);
                else if (key !== 'name')
                    repo[key] = clone(value);
            }
            if (repos.some((r) => r.name === name))
                fail(`${base}.name`, `repository ${name} is listed twice`);
            repos.push(repo);
        });
    }
    const org = String(values.trusted_author_org ?? '').toLowerCase();
    if ((values.trusted_author_teams ?? []).length && !org)
        fail('trusted_author_teams', 'trusted_author_teams needs trusted_author_org');
    repos.forEach((repo, index) => {
        if ((repo.trusted_author_teams ?? []).length && !org)
            fail(`repos.${index}.trusted_author_teams`, `trusted_author_teams for ${repo.name} needs trusted_author_org`);
        if ((repo.review_author_exceptions ?? []).length && repo.name.split('/')[0] !== org) {
            fail(`repos.${index}.review_author_exceptions`, `review_author_exceptions for ${repo.name} need a repository owned by trusted_author_org`);
        }
    });
    if (values.slice_max_changed_lines > values.max_changed_lines)
        fail('slice_max_changed_lines', 'slice_max_changed_lines cannot be above max_changed_lines');
    return finish(errors, values, repos);
}
function finish(errors, values, repos) {
    const first = Object.values(errors)[0] ?? null;
    return { ok: first === null, error: first, errors, values, repos };
}
/** Parses a stored config string; malformed text yields defaults and an error, never a throw. */
export function parseConfig(text, spec = SPEC) {
    if (text == null || String(text).trim() === '')
        return validate({}, spec);
    let raw;
    try {
        raw = JSON.parse(String(text));
    }
    catch (e) {
        const result = validate({}, spec);
        return { ...result, ok: false, error: `the settings are not JSON: ${e.message}`, errors: { '': `the settings are not JSON: ${e.message}` } };
    }
    return validate(raw, spec);
}
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
/** The config object to store: values that differ from a default, and every repository. */
export function buildConfig(values, repos, spec = SPEC) {
    const out = {};
    for (const f of globalFields(spec))
        if (f.key in values && !same(values[f.key], f.default))
            out[f.key] = clone(values[f.key]);
    out.repos = repos.map((repo) => {
        const entry = { name: repo.name };
        for (const f of spec.repo_fields)
            if (f.key !== 'name' && f.key in repo && !same(repo[f.key], f.default))
                entry[f.key] = clone(repo[f.key]);
        return entry;
    });
    return out;
}
/** Form text for one field. */
export function toInput(field, value) {
    if (field.type === 'list')
        return (value ?? []).join('\n');
    if (field.type === 'exceptions')
        return (value ?? []).map((e) => `${e.number}:${e.login}`).join('\n');
    if (field.type === 'bool')
        return Boolean(value);
    return value == null ? '' : String(value);
}
/** A typed value from form text; text that is not a value of the type is passed on for validation to refuse. */
export function fromInput(field, input) {
    switch (field.type) {
        case 'bool':
            return input;
        case 'int':
        case 'number': {
            const text = String(input).trim();
            return text !== '' && Number.isFinite(Number(text)) ? Number(text) : text;
        }
        case 'list':
            return String(input).split('\n').map((s) => s.trim()).filter(Boolean);
        case 'exceptions':
            return String(input).split('\n').map((s) => s.trim()).filter(Boolean).map((line) => {
                const at = line.indexOf(':');
                const number = Number(line.slice(0, at));
                return at > 0 && Number.isInteger(number) ? { number, login: line.slice(at + 1).trim() } : { line };
            });
        case 'repo':
            return String(input).trim();
        default:
            return String(input);
    }
}
/** Builds the save_settings arguments, or the reason it cannot. */
export function settingsArgs({ enabled, values, repos }, now = new Date()) {
    const config = buildConfig(values, repos);
    const result = validate(config);
    if (!result.ok)
        return { ok: false, error: result.error, errors: result.errors };
    return {
        ok: true,
        args: { settings_id: 'default', enabled: Boolean(enabled), config: JSON.stringify(config), updated_at: now.toISOString() },
    };
}
// Pure view logic for the reviewer page: lanes, actions, commands and
// aggregates over the surface's rows. Nothing here touches the network.
export const STAGES = ['triage', 'find', 'cross_check', 'second_look', 'audit', 'verify', 'escalate', 'write', 'suggest'];
export const STAGE_LABELS = {
    triage: 'Triage',
    find: 'Find',
    cross_check: 'Cross-check',
    second_look: 'Second look',
    audit: 'Audit',
    verify: 'Verify',
    escalate: 'Escalate',
    write: 'Write',
    suggest: 'Suggest',
};
export const LANES = [
    { id: 'local', label: 'Local' },
    { id: 'to_review', label: 'To review' },
    { id: 'reviewing', label: 'Reviewing' },
    { id: 'reviewed', label: 'Reviewed' },
    { id: 'needs_you', label: 'Needs you' },
];
export const OPEN_DRAFT = ['draft', 'approved', 'failed'];
const WAITING = ['queued', 'waiting', 'idle', ''];
/** Parses a JSON text field; anything malformed or of the wrong shape gives `fallback`. */
export function parseJson(text, fallback) {
    if (text == null || text === '')
        return fallback;
    try {
        const value = JSON.parse(String(text));
        if (Array.isArray(fallback))
            return Array.isArray(value) ? value : fallback;
        if (fallback && typeof fallback === 'object')
            return value && typeof value === 'object' && !Array.isArray(value) ? value : fallback;
        return value;
    }
    catch {
        return fallback;
    }
}
export function rows(query) {
    return Array.isArray(query?.data?.results) ? query.data.results : [];
}
export function newest(list, key) {
    return [...list].sort((a, b) => String(b?.[key] ?? '').localeCompare(String(a?.[key] ?? '')));
}
/** The draft that belongs to a target: the one it names, else its newest. */
export function draftFor(target, drafts) {
    if (!target)
        return null;
    const named = target.draft_id ? drafts.find((d) => d.draft_id === target.draft_id) : null;
    return named ?? newest(drafts.filter((d) => d.target_id === target.target_id), 'created_at')[0] ?? null;
}
export function isOpenDraft(draft) {
    return Boolean(draft) && OPEN_DRAFT.includes(draft.status);
}
export function isLocal(target) {
    return target?.pr_state === 'local' || String(target?.target_id ?? '').startsWith('local:');
}
export function lane(target, draft = null) {
    const stage = target?.stage ?? '';
    if (isLocal(target))
        return 'local';
    if (String(target?.needs_you ?? '').trim() || isOpenDraft(draft) || stage === 'failed' || stage === 'held' || target?.hold)
        return 'needs_you';
    if (stage === 'reviewing')
        return 'reviewing';
    if (WAITING.includes(stage))
        return 'to_review';
    return 'reviewed';
}
export function board(targets, drafts) {
    const lanes = Object.fromEntries(LANES.map((l) => [l.id, []]));
    for (const t of newest(targets, 'pr_updated_at'))
        lanes[lane(t, draftFor(t, drafts))].push(t);
    return lanes;
}
/** Actions the owner may take on a target in its current state, in display order. */
export function availableActions(target, draft = null) {
    if (!target)
        return [];
    if (isLocal(target)) {
        const out = [];
        if (isOpenDraft(draft))
            out.push('edit', 'discard');
        if (target.stage === 'reviewing')
            out.push('cancel');
        else
            out.push('local');
        return out;
    }
    const out = [];
    if (isOpenDraft(draft))
        out.push('post', 'edit', 'discard');
    if (target.stage !== 'reviewing')
        out.push('rereview');
    if (target.stage === 'reviewing')
        out.push('cancel');
    if (target.failed_sha)
        out.push('retry');
    out.push(target.hold ? 'release' : 'hold');
    out.push(target.skip_until_sha ? 'unskip' : 'skip');
    return out;
}
export const ACTION_LABELS = {
    post: 'Post',
    edit: 'Save edits',
    discard: 'Discard',
    rereview: 'Re-review',
    hold: 'Hold',
    release: 'Release',
    skip: 'Skip until push',
    unskip: 'Unskip',
    cancel: 'Cancel',
    retry: 'Retry',
    review: 'Review',
    local: 'Review again',
    check: 'Check',
    sync: 'Check now',
};
/** One ReviewCommand document. */
export function buildCommand(action, { target_id = '', draft_id = '', payload = null, path = '' } = {}, now = new Date()) {
    const command_id = `${action}:${target_id}:${now.getTime()}`;
    const command = {
        command_id,
        chain_id: command_id,
        action,
        target_id,
        draft_id,
        origin: 'page',
        requested_at: now.toISOString(),
        payload: payload == null ? '' : JSON.stringify(payload),
    };
    if (path)
        command.path = path;
    return command;
}
/** The command for an action on a target, or null when the state does not allow it. */
export function actionCommand(action, target, draft, extra = {}, now = new Date()) {
    if (!availableActions(target, draft).includes(action))
        return null;
    const draft_id = ['post', 'edit', 'discard'].includes(action) ? draft.draft_id : '';
    let payload = null;
    if (action === 'hold')
        payload = { reason: String(extra.reason ?? '').slice(0, 200) };
    if (action === 'edit')
        payload = extra.payload ?? {};
    const path = isLocal(target) ? localRoot(target) : '';
    return buildCommand(action, { target_id: target.target_id, draft_id, payload, path }, now);
}
/** The working-tree folder a local target names (`local:owner/repo:/folder`). */
export function localRoot(target) {
    const id = String(target?.target_id ?? '');
    if (!id.startsWith('local:'))
        return '';
    const rest = id.slice('local:'.length);
    const at = rest.indexOf(':');
    return at < 0 ? '' : rest.slice(at + 1);
}
/** The verifiable record of a local review that belongs to a draft. */
export function recordFor(draft, records) {
    if (!draft)
        return null;
    return records.find((r) => r.draft_id === draft.draft_id) ?? null;
}
export function reviewLink(draft) {
    const url = draft?.posted_url;
    if (draft?.status !== 'posted' || typeof url !== 'string')
        return '';
    const match = /^https:\/\/github\.com\/([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)\/pull\/([1-9][0-9]*)#pullrequestreview-[1-9][0-9]*$/.exec(url);
    return match && match[1].toLowerCase() === draft.repo?.toLowerCase() && match[2] === String(draft.number) ? url : '';
}
export function recordStatus(record) {
    if (!record)
        return { verified: false, label: 'No record', mismatches: [], match: '' };
    const mismatches = parseJson(record.mismatches, []);
    return {
        verified: record.verified === true,
        label: record.verified === true ? `Verified against ${record.verified_against}` : `Not verified (${mismatches.length} problem${mismatches.length === 1 ? '' : 's'})`,
        mismatches,
        match: record.pr_match || '',
    };
}
export function validNumber(value) {
    const n = Number(String(value ?? '').trim());
    return Number.isInteger(n) && n > 0 ? n : null;
}
/**
 * Commands on a local review's record: check it against the working tree,
 * check it against a pull request's head, or post it to that pull request.
 * Posting needs an open draft, a verified record and a pull request number.
 */
export function recordCommand(kind, target, draft, record, number = '', now = new Date()) {
    if (!isLocal(target) || !draft || !record)
        return null;
    const n = validNumber(number);
    const base = { target_id: target.target_id, draft_id: draft.draft_id };
    if (kind === 'check_tree')
        return buildCommand('check', { ...base, path: localRoot(target) }, now);
    if (kind === 'check_pull')
        return n ? buildCommand('check', { ...base, payload: { number: n } }, now) : null;
    if (kind === 'post' || kind === 'post_receipt') {
        const payload = kind === 'post_receipt' ? { number: n, receipt: true } : { number: n };
        return n && record.verified === true && isOpenDraft(draft) ? buildCommand('post', { ...base, payload }, now) : null;
    }
    return null;
}
/** The edit payload: the body, comment bodies that changed, and removed fingerprints. */
export function editPayload(draft, { body, comments = {}, removed = [] }) {
    const original = parseJson(draft?.findings, []);
    const gone = [...new Set(removed.filter(Boolean))];
    const changed = [];
    for (const c of original) {
        if (!c?.fingerprint || gone.includes(c.fingerprint))
            continue;
        const next = comments[c.fingerprint];
        if (typeof next === 'string' && next !== c.body)
            changed.push({ fingerprint: c.fingerprint, body: next });
    }
    return { body: body ?? draft?.body ?? '', comments: changed, removed: gone };
}
const SHA = /^[0-9a-f]{40}$/;
/** Validates the review form; returns {ok, error} or {ok, command}. */
export function reviewRequest({ repo, number, head_sha = '', base_sha = '' }, allowlist, now = new Date()) {
    const name = String(repo ?? '').trim().toLowerCase();
    if (!name)
        return { ok: false, error: 'Choose a repository.' };
    if (!allowlist.map((r) => r.toLowerCase()).includes(name))
        return { ok: false, error: `${name} is not on the allowlist.` };
    const n = Number(String(number ?? '').trim());
    if (!Number.isInteger(n) || n <= 0)
        return { ok: false, error: 'The pull request number must be a positive whole number.' };
    const head = String(head_sha ?? '').trim().toLowerCase();
    const base = String(base_sha ?? '').trim().toLowerCase();
    if (Boolean(head) !== Boolean(base))
        return { ok: false, error: 'Give both commits or neither.' };
    if (head && (!SHA.test(head) || !SHA.test(base)))
        return { ok: false, error: 'Commits must be full 40-character hexadecimal SHAs.' };
    const payload = head ? { head_sha: head, base_sha: base } : {};
    return { ok: true, command: buildCommand('review', { target_id: `${name}#${n}`, payload }, now) };
}
// The draft may have fewer comments than the immutable local record.
export function reviewOverview(draft, removed = [], stale = false) {
    const scope = parseJson(draft?.coverage, {});
    const findings = parseJson(draft?.findings, null);
    if (!Array.isArray(findings) || findings.some(c => !c?.path || !['blocker', 'issue', 'nit'].includes(c.severity)))
        return null;
    const kept = findings.filter(c => !removed.includes(c.fingerprint));
    const count = level => kept.filter(c => c.severity === level).length;
    const blockers = count('blocker'), issues = count('issue'), nits = count('nit');
    const limited = scope.complete !== true || !['local', 'full'].includes(scope.mode)
        || ['beyond', 'skipped', 'limitations'].some(key => !Array.isArray(scope[key]) || scope[key].length);
    const score = stale || limited ? null : blockers > 1 ? 5 : blockers ? 4 : issues ? 3 : nits ? 2 : 1;
    const labels = ['Limited scope', 'No findings', 'Nits only', 'Issues raised', 'One blocker', 'Multiple blockers'];
    return { score, label: stale ? 'Earlier revision' : labels[score ?? 0], blockers, issues, nits,
        files: new Set(kept.map(c => c.path)).size };
}
export function severity(point) {
    if (point?.inline === false)
        return 'also-noticed';
    return point?.blocking ? 'blocker' : 'issue';
}
export function points(draft) {
    return parseJson(draft?.points, []).filter((p) => p && typeof p === 'object');
}
export function comments(draft) {
    return parseJson(draft?.findings, []).filter((c) => c && typeof c === 'object');
}
export function coverage(draft) {
    const raw = parseJson(draft?.coverage, {});
    const list = (v) => (Array.isArray(v) ? v : []);
    return {
        complete: Boolean(raw.complete),
        mode: typeof raw.mode === 'string' ? raw.mode : '',
        slices: list(raw.slices).filter((s) => s && typeof s === 'object').map((s) => ({
            name: String(s.name ?? ''),
            paths: list(s.paths).map(String),
            changed: Number(s.changed) || 0,
            risk: Number(s.risk) || 0,
            reasons: list(s.reasons).map(String),
            passes: list(s.passes).filter((p) => p && typeof p === 'object'),
        })),
        beyond: list(raw.beyond),
        skipped: list(raw.skipped),
        rule_files: list(raw.rule_files),
        limitations: list(raw.limitations).map((l) => (typeof l === 'string' ? l : JSON.stringify(l))),
    };
}
/** Passes for one run, ordered by stage then unit (s0 < s1 < s10). */
export function runPasses(passes, runId) {
    if (!runId)
        return [];
    const order = (p) => STAGES.indexOf(p.stage) < 0 ? STAGES.length : STAGES.indexOf(p.stage);
    return passes
        .filter((p) => p.run_id === runId)
        .sort((a, b) => order(a) - order(b) || String(a.unit ?? '').localeCompare(String(b.unit ?? ''), undefined, { numeric: true }) || String(a.at ?? '').localeCompare(String(b.at ?? '')));
}
const num = (v) => (Number.isFinite(Number(v)) ? Number(v) : 0);
export function stats(runs, drafts) {
    let rejected = 0;
    for (const d of drafts)
        rejected += num(parseJson(d.stats, {}).rejected);
    return {
        reviews: runs.filter((r) => r.status === 'done').length,
        findings: drafts.reduce((sum, d) => sum + num(d.findings_count), 0),
        posted: drafts.filter((d) => d.status === 'posted').length,
        discarded: drafts.filter((d) => d.status === 'discarded').length + rejected,
    };
}
/** Per-stage totals over passes, one row per stage in pipeline order. */
export function usage(passes) {
    const by = Object.fromEntries(STAGES.map((s) => [s, { stage: s, passes: 0, skipped: 0, failures: 0, turns: 0, model_calls: 0, tool_calls: 0, prompt_bytes: 0, answer_bytes: 0, ms: 0 }]));
    for (const p of passes) {
        const row = by[p.stage];
        if (!row)
            continue;
        row.passes += 1;
        if (p.status === 'skipped')
            row.skipped += 1;
        if (p.status === 'failed')
            row.failures += 1;
        for (const k of ['turns', 'model_calls', 'tool_calls', 'prompt_bytes', 'answer_bytes', 'ms'])
            row[k] += num(p[k]);
    }
    return STAGES.map((s) => by[s]);
}
export function events(list) {
    return newest(list, 'at');
}
/** The repositories a stored config allowlists. */
export function allowlist(repos) {
    return (repos ?? []).map((r) => r.name);
}
export function when(value, now = Date.now()) {
    const time = Date.parse(value ?? '');
    if (!Number.isFinite(time))
        return 'never';
    const seconds = Math.max(0, Math.round((now - time) / 1000));
    if (seconds < 60)
        return `${seconds}s ago`;
    const minutes = Math.floor(seconds / 60);
    if (minutes < 60)
        return `${minutes}m ago`;
    const hours = Math.floor(minutes / 60);
    return hours < 48 ? `${hours}h ago` : new Date(time).toISOString().slice(0, 10);
}
// ---- view ----
const commentsOf = comments;
const coverageOf = coverage;
const pointsOf = points;
const sortEvents = events;
const statsOf = stats;
const usageOf = usage;
const SURFACE = 'reviewer';
const SEVERITY_VARIANT = { blocker: 'destructive', issue: 'yellow', 'also-noticed': 'outline' };
const STAGE_VARIANT = { reviewing: 'brand', reviewed: 'success', failed: 'destructive', held: 'yellow', queued: 'secondary', waiting: 'secondary' };
const muted = { color: 'var(--text-muted)', fontSize: 12 };
const column = { display: 'flex', flexDirection: 'column', gap: 6 };
function failure(error) {
    toast.error(String(error?.message ?? error));
}
async function send(ctx, command, message) {
    await ctx.data.call(SURFACE, 'send_command', command);
    toast.success(message);
}
function LaneCard({ target, selected, onSelect }) {
    return (_jsx(Button, { variant: selected ? 'secondary' : 'ghost', onClick: () => onSelect(target.target_id), style: { height: 'auto', padding: '6px 8px', textAlign: 'left', justifyContent: 'flex-start', whiteSpace: 'normal' }, children: _jsxs("span", { style: { display: 'flex', flexDirection: 'column', gap: 2, minWidth: 0 }, children: [_jsx("span", { style: { fontFamily: 'var(--font-mono)', fontSize: 12 }, children: target.target_id }), _jsx("span", { children: target.title || 'Untitled' }), _jsxs("span", { style: muted, children: ["by ", target.author || 'unknown'] }), _jsxs("span", { style: { display: 'flex', gap: 4, alignItems: 'center', flexWrap: 'wrap' }, children: [_jsx(Badge, { variant: STAGE_VARIANT[target.stage] ?? 'outline', children: target.stage || 'idle' }), target.stage_note ? _jsx("span", { style: muted, children: target.stage_note }) : null, target.needs_you ? _jsx("span", { style: muted, children: target.needs_you }) : null] })] }) }));
}
function Board({ lanes, selected, onSelect }) {
    return (_jsx("div", { style: { display: 'grid', gridTemplateColumns: 'repeat(4, minmax(0, 1fr))', gap: 8 }, children: LANES.map((l) => (_jsxs("div", { style: column, children: [_jsxs("strong", { children: [l.label, " (", lanes[l.id].length, ")"] }), _jsx(ScrollArea, { style: { maxHeight: 420 }, children: _jsx("div", { style: column, children: lanes[l.id].length
                            ? lanes[l.id].map((t) => _jsx(LaneCard, { target: t, selected: t.target_id === selected, onSelect: onSelect }, t.target_id))
                            : _jsx("span", { style: muted, children: "Nothing here" }) }) })] }, l.id))) }));
}
function Progress({ target, draft, passes }) {
    const list = runPasses(passes, target.run_id);
    const cov = coverageOf(draft);
    return (_jsxs(_Fragment, { children: [_jsx(Row, { label: "Stage", description: target.stage_note || '', children: _jsx(Badge, { variant: STAGE_VARIANT[target.stage] ?? 'outline', children: target.stage || 'idle' }) }), list.length ? (_jsx(StackedRow, { label: "Passes of this run", children: _jsx(Table, { columns: ['stage', 'unit', 'status', 'turns', 'tool_calls', 'ms'], rows: list.map((p) => ({ stage: STAGE_LABELS[p.stage] ?? p.stage, unit: p.unit, status: p.status, turns: p.turns ?? 0, tool_calls: p.tool_calls ?? 0, ms: p.ms ?? 0 })) }) })) : null, draft ? (_jsx(StackedRow, { label: "Coverage", description: `${cov.complete ? 'Complete' : 'Incomplete'}${cov.mode ? `, ${cov.mode}` : ''}`, children: _jsxs("div", { style: column, children: [cov.slices.map((s) => (_jsxs("div", { children: [_jsx("strong", { children: s.name }), " ", _jsxs("span", { style: muted, children: [s.changed, " changed lines, risk ", s.risk, s.reasons.length ? ` (${s.reasons.join(', ')})` : ''] }), _jsx("div", { style: muted, children: s.paths.join(', ') }), _jsx("div", { style: { display: 'flex', gap: 4, flexWrap: 'wrap' }, children: s.passes.map((p, i) => _jsx(Badge, { variant: p.status === 'failed' ? 'destructive' : p.status === 'skipped' ? 'outline' : 'secondary', children: `${STAGE_LABELS[p.stage] ?? p.stage}: ${p.status}` }, i)) })] }, s.name))), cov.skipped.length ? _jsxs("div", { style: muted, children: ["Skipped: ", cov.skipped.map((x) => (typeof x === 'string' ? x : JSON.stringify(x))).join(', ')] }) : null, cov.beyond.length ? _jsxs("div", { style: muted, children: ["Read beyond the diff: ", cov.beyond.map((x) => (typeof x === 'string' ? x : JSON.stringify(x))).join(', ')] }) : null, cov.rule_files.length ? _jsxs("div", { style: muted, children: ["House rules: ", cov.rule_files.map((x) => (typeof x === 'string' ? x : JSON.stringify(x))).join(', ')] }) : null, cov.limitations.map((l, i) => _jsx("div", { style: { color: 'var(--warning)', fontSize: 12 }, children: l }, i))] }) })) : null] }));
}
function Point({ point, removed, onToggle, editable }) {
    const kind = severity(point);
    return (_jsxs("div", { style: { borderTop: '1px solid var(--border)', padding: '8px 0', display: 'flex', flexDirection: 'column', gap: 4, opacity: removed ? 0.5 : 1 }, children: [_jsxs("div", { style: { display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }, children: [_jsx(Badge, { variant: SEVERITY_VARIANT[kind], children: kind }), _jsx(Fact, { mono: true, children: `${point.path ?? ''}:${point.line ?? ''}` }), _jsx("strong", { children: point.title }), point.confidence != null ? _jsxs("span", { style: muted, children: ["confidence ", point.confidence] }) : null, point.stage ? _jsxs("span", { style: muted, children: ["from ", STAGE_LABELS[point.stage] ?? point.stage] }) : null, editable && point.fingerprint ? (_jsx(Button, { size: "sm", variant: "ghost", onClick: () => onToggle(point.fingerprint), children: removed ? 'Keep' : 'Remove' })) : null] }), point.failure_mode ? _jsx("div", { style: { fontSize: 13 }, children: point.failure_mode }) : null, point.evidence ? _jsx("div", { style: { ...muted, whiteSpace: 'pre-wrap' }, children: typeof point.evidence === 'string' ? point.evidence : JSON.stringify(point.evidence) }) : null, point.impact || point.likelihood ? _jsxs("div", { style: muted, children: ["impact ", point.impact ?? '-', ", likelihood ", point.likelihood ?? '-'] }) : null] }));
}
function LocalRecord({ ctx, target, draft, record, onDone }) {
    const [number, setNumber] = useState(record?.pr_number ? String(record.pr_number) : '');
    const [busy, setBusy] = useState(false);
    const status = recordStatus(record);
    const link = reviewLink(draft);
    async function run(kind, label) {
        const command = recordCommand(kind, target, draft, record, number);
        if (!command)
            return toast.error(kind.startsWith('post') ? 'Posting needs a verified record, an open draft and a pull request number' : 'Name a pull request number first');
        setBusy(true);
        try {
            await send(ctx, command, label);
            onDone();
        }
        catch (error) {
            failure(error);
        }
        finally {
            setBusy(false);
        }
    }
    if (!record)
        return _jsx(Row, { label: "Record", description: "The record is written when the review finishes." });
    return (_jsxs(_Fragment, { children: [_jsx(Row, { label: "Record", description: status.label, children: _jsx(Badge, { variant: status.verified ? 'success' : 'destructive', children: status.verified ? 'verified' : 'not verified' }) }), status.mismatches.length ? _jsx(StackedRow, { label: "Problems", children: _jsx("div", { style: column, children: status.mismatches.map((m, i) => _jsx("span", { style: muted, children: m }, i)) }) }) : null, _jsx(Row, { label: "State read", description: `base ${String(record.base_sha ?? '').slice(0, 12)} (${record.base_source}); ${record.commit_sha ? `commit ${String(record.commit_sha).slice(0, 12)}${record.branch ? ` on ${record.branch}` : ''}` : 'commit unknown'}`, children: _jsx(Fact, { mono: true, title: record.tree_hash, children: `tree ${String(record.tree_hash ?? '').slice(0, 12)}` }) }), _jsx(Row, { label: "Diff and record", description: `prompts ${String(record.prompts_version ?? '').slice(0, 12)}, pack ${record.pack_version}`, children: _jsx(Fact, { mono: true, title: record.record_hash, children: `diff ${String(record.diff_hash ?? '').slice(0, 12)}` }) }), _jsx(Row, { label: "Pull request", description: status.match ? `#${record.pr_number}: ${status.match}` : 'Post this review once the change is pushed and its pull request is open. Inline posting requires matching files. A receipt also requires the same merge base.', children: _jsxs("div", { style: { display: 'flex', gap: 8, alignItems: 'center' }, children: [_jsx(Input, { value: number, placeholder: "PR number", onChange: (e) => setNumber(e.target.value), style: { width: 110 } }), _jsx(Button, { size: "sm", variant: "outline", disabled: busy, onClick: () => run('check_tree', 'Checking against the working tree'), children: "Check tree" }), _jsx(Button, { size: "sm", variant: "outline", disabled: busy, onClick: () => run('check_pull', 'Checking against the pull request'), children: "Check PR" }), _jsx(Button, { size: "sm", variant: "brand", disabled: busy || !status.verified, onClick: () => run('post', 'Posting to the pull request'), children: "Post" })] }) }), link ? _jsx(StackedRow, { label: "Review link", description: "Share with people who can read this repository.", children: _jsx(Input, { value: link, readOnly: true }) }) : isOpenDraft(draft) ? _jsx(Row, { label: "Review receipt", description: "Post all findings in one review with hashes of the record, changed files and text. Requires a matching PR.", children: _jsx(Button, { size: "sm", variant: "outline", disabled: busy || !status.verified || !validNumber(number), onClick: () => run('post_receipt', 'Posting with a receipt'), children: "Post with receipt" }) }) : null, _jsx(StackedRow, { label: "Hashed summary", description: "Markdown anyone with the same files can check.", children: _jsx(Textarea, { value: record.summary ?? '', rows: 6, readOnly: true }) })] }));
}
function ReviewOverview({ draft, removed, stale }) {
    const data = reviewOverview(draft, removed, stale);
    if (!data)
        return null;
    const { score, label, blockers, issues, nits, files } = data;
    const color = score >= 4 ? 'var(--destructive)' : score === 3 ? 'var(--warning)' : 'var(--primary)';
    const meter = _jsx("div", {
        'aria-hidden': true,
        style: { display: 'flex', gap: 4, width: 116 },
        children: [1, 2, 3, 4, 5].map(n => _jsx("span", {
            style: { flex: 1, height: 6, borderRadius: 3, background: n <= score ? color : 'var(--border)' }
        }, n))
    });
    const counts = [['Blockers', blockers], ['Issues', issues], ['Nits', nits], ['Files with findings', files]];
    return _jsx(StackedRow, {
        label: "Review priority",
        description: "Based on the comments kept in this draft. Record verification is separate.",
        children: _jsxs("div", { style: column, children: [
            _jsxs("div", { style: { display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }, children: [
                meter, _jsx("strong", { children: score ? `${score}/5` : 'Unscored' }), _jsx("span", { children: label })
            ] }),
            _jsx("div", { style: { display: 'flex', gap: 16, flexWrap: 'wrap' }, children: counts.map(([name, value]) =>
                _jsxs("div", { children: [_jsx("div", { style: muted, children: name }), _jsx("strong", { children: value })] }, name))
            })
        ] })
    });
}
function Dossier({ ctx, target, draft, record, passes, onDone }) {
    const [busy, setBusy] = useState(false);
    const [body, setBody] = useState(draft?.body ?? '');
    const [edits, setEdits] = useState({});
    const [removed, setRemoved] = useState([]);
    const [reason, setReason] = useState('');
    useEffect(() => {
        setBody(draft?.body ?? '');
        setEdits({});
        setRemoved([]);
    }, [draft?.draft_id, draft?.updated_at]);
    const allowed = availableActions(target, draft);
    const editable = allowed.includes('edit');
    const pts = pointsOf(draft);
    const cmts = commentsOf(draft);
    const toggle = (print) => setRemoved((r) => (r.includes(print) ? r.filter((x) => x !== print) : [...r, print]));
    async function act(action) {
        const extra = action === 'hold' ? { reason } : action === 'edit' ? { payload: editPayload(draft, { body, comments: edits, removed }) } : {};
        const command = actionCommand(action, target, draft, extra);
        if (!command)
            return;
        setBusy(true);
        try {
            await send(ctx, command, `${ACTION_LABELS[action]}: sent`);
            onDone();
        }
        catch (error) {
            failure(error);
        }
        finally {
            setBusy(false);
        }
    }
    return (_jsxs(Group, { title: target.title || target.target_id, action: isLocal(target) ? null : _jsx(Button, { size: "sm", variant: "ghost", disabled: !target.url, onClick: () => ctx.os?.openExternal?.(target.url), children: "Open on GitHub" }), children: [draft ? _jsx(ReviewOverview, { draft, removed, stale: draft.status === 'stale' || (!isLocal(target) && target.head_sha && draft.head_sha !== target.head_sha) }) : null, _jsx(Row, { label: isLocal(target) ? 'Local change' : 'Pull request', description: isLocal(target) ? 'Reviewed before it is pushed' : `by ${target.author || 'unknown'} into ${target.base_ref || 'base'}`, children: _jsx(Fact, { mono: true, children: target.target_id }) }), _jsx(Row, { label: "Head", children: _jsx(Fact, { mono: true, title: target.head_sha, children: String(target.head_sha ?? '').slice(0, 12) }) }), target.hold ? _jsx(Row, { label: "Held", description: target.hold_reason || '' }) : null, target.skip_until_sha ? _jsx(Row, { label: "Skipped until a push", description: target.skip_reason || '' }) : null, target.needs_you ? _jsx(Row, { label: "Needs you", description: target.needs_you }) : null, _jsx(Progress, { target: target, draft: draft, passes: passes }), isLocal(target) ? _jsx(LocalRecord, { ctx: ctx, target: target, draft: draft, record: record, onDone: onDone }) : null, draft ? (_jsx(Row, { label: "Draft", description: `${draft.findings_count ?? 0} comments, ${draft.blockers_count ?? 0} blocking; would post as ${draft.event === 'REQUEST_CHANGES' ? 'request changes' : 'comment'}${draft.edited ? '; edited' : ''}`, children: _jsx(Badge, { variant: draft.status === 'posted' ? 'success' : draft.status === 'failed' ? 'destructive' : 'outline', children: draft.status }) })) : _jsx(Row, { label: "Draft", description: "No draft yet" }), draft?.error ? _jsx(Row, { label: "Last error", description: draft.error }) : null, draft?.hold_note ? _jsx(Row, { label: "Held back", description: draft.hold_note }) : null, reviewLink(draft) ? (_jsx(Row, { label: "Posted", children: _jsx(Button, { size: "sm", variant: "link", onClick: () => ctx.os?.openExternal?.(reviewLink(draft)), children: "View review" }) })) : null, _jsx(Row, { label: "Actions", children: _jsxs("div", { style: { display: 'flex', gap: 8, flexWrap: 'wrap', justifyContent: 'flex-end', alignItems: 'center' }, children: [allowed.includes('hold') ? _jsx(Input, { value: reason, placeholder: "Hold reason", onChange: (e) => setReason(e.target.value), style: { width: 160 } }) : null, allowed.map((a) => (_jsx(Button, { size: "sm", variant: a === 'post' ? 'brand' : 'outline', disabled: busy, onClick: () => act(a), children: ACTION_LABELS[a] }, a)))] }) }), pts.length ? (_jsx(StackedRow, { label: "Findings", children: _jsx("div", { children: pts.map((p, i) => _jsx(Point, { point: p, editable: editable, removed: removed.includes(p.fingerprint), onToggle: toggle }, p.fingerprint || i)) }) })) : null, draft ? (_jsx(StackedRow, { label: "Summary", description: editable ? 'Edit, then Save edits before posting.' : '', children: editable
                    ? _jsx(Textarea, { value: body, rows: 8, onChange: (e) => setBody(e.target.value) })
                    : _jsx("div", { style: { whiteSpace: 'pre-wrap', fontSize: 13 }, children: draft.body }) })) : null, cmts.length ? (_jsx(StackedRow, { label: "Inline comments", children: _jsx("div", { style: column, children: cmts.map((c, i) => (_jsxs("div", { style: { ...column, opacity: removed.includes(c.fingerprint) ? 0.5 : 1 }, children: [_jsxs("span", { style: { display: 'flex', gap: 8, alignItems: 'center' }, children: [_jsx(Fact, { mono: true, children: `${c.path ?? ''}:${c.line ?? ''}` }), editable && c.fingerprint ? _jsx(Button, { size: "sm", variant: "ghost", onClick: () => toggle(c.fingerprint), children: removed.includes(c.fingerprint) ? 'Keep' : 'Remove' }) : null] }), editable && c.fingerprint
                                ? _jsx(Textarea, { value: edits[c.fingerprint] ?? c.body ?? '', rows: 4, onChange: (e) => setEdits({ ...edits, [c.fingerprint]: e.target.value }) })
                                : _jsx("div", { style: { whiteSpace: 'pre-wrap', fontSize: 13 }, children: c.body })] }, c.fingerprint || i))) }) })) : null] }));
}
function ReviewForm({ ctx, repos, onDone }) {
    const [repo, setRepo] = useState('');
    const [number, setNumber] = useState('');
    const [head, setHead] = useState('');
    const [base, setBase] = useState('');
    const [error, setError] = useState('');
    async function submit() {
        const result = reviewRequest({ repo, number, head_sha: head, base_sha: base }, repos);
        if (!result.ok)
            return setError(result.error);
        setError('');
        try {
            await send(ctx, result.command, `Review requested for ${result.command.target_id}`);
            onDone();
        }
        catch (e) {
            failure(e);
        }
    }
    return (_jsxs(Group, { title: "Review a pull request", action: _jsx(Button, { size: "sm", onClick: submit, children: "Review" }), children: [_jsx(Row, { label: "Repository", description: "Only allowlisted repositories.", children: _jsx(Select, { options: repos, value: repo, onChange: setRepo, placeholder: "owner/name" }) }), _jsx(Row, { label: "Number", children: _jsx(Input, { type: "number", value: number, onChange: (e) => setNumber(e.target.value), style: { width: 120 } }) }), _jsx(Row, { label: "Head commit", description: "Optional; give both commits or neither.", children: _jsx(Input, { value: head, onChange: (e) => setHead(e.target.value), placeholder: "40-character SHA" }) }), _jsx(Row, { label: "Base commit", children: _jsx(Input, { value: base, onChange: (e) => setBase(e.target.value), placeholder: "40-character SHA" }) }), error ? _jsx(Row, { label: "Not sent", description: error }) : null] }));
}
function Activity({ events, runs, drafts, passes }) {
    const s = statsOf(runs, drafts);
    return (_jsxs(_Fragment, { children: [_jsxs("div", { style: { display: 'grid', gridTemplateColumns: 'repeat(4, minmax(0, 1fr))', gap: 8 }, children: [_jsx(Stat, { label: "Reviews done", value: s.reviews }), _jsx(Stat, { label: "Findings raised", value: s.findings }), _jsx(Stat, { label: "Posted", value: s.posted, tone: "good" }), _jsx(Stat, { label: "Discarded or rejected", value: s.discarded })] }), _jsxs(Group, { title: "Stages", children: [_jsx(Row, { label: "Order", description: "Each stage reads through its own inference slot, bound on install.", children: _jsx("span", { style: muted, children: STAGES.map((st) => STAGE_LABELS[st]).join(' → ') }) }), _jsx(Table, { columns: ['stage', 'passes', 'skipped', 'failures', 'turns', 'model_calls', 'tool_calls', 'prompt_bytes', 'answer_bytes', 'ms'], rows: usageOf(passes).map((u) => ({ ...u, stage: STAGE_LABELS[u.stage] })) }), _jsx("span", { style: muted, children: "A skipped pass means its stage's slot is unbound." })] }), _jsx(Group, { title: "Activity", children: events.length
                    ? events.slice(0, 50).map((e) => (_jsx(Row, { label: `${e.action}${e.target_id ? ` ${e.target_id}` : ''}`, description: e.message, children: _jsx("span", { style: { ...muted, color: e.level === 'error' ? 'var(--destructive)' : muted.color }, children: when(e.at) }) }, e.event_id)))
                    : _jsx(EmptyState, { title: "No activity yet" }) })] }));
}
function FieldInput({ field, value, onChange }) {
    if (field.type === 'bool')
        return _jsx(Switch, { checked: Boolean(value), onCheckedChange: onChange });
    if (field.type === 'enum')
        return _jsx(Select, { options: field.values, value: value, onChange: onChange });
    if (field.type === 'list' || field.type === 'exceptions' || (field.type === 'text' && field.max_length > 200)) {
        return _jsx(Textarea, { value: value, rows: 3, onChange: (e) => onChange(e.target.value), placeholder: field.type === 'exceptions' ? 'number:login, one per line' : 'one per line' });
    }
    const numeric = field.type === 'int' || field.type === 'number';
    return _jsx(Input, { type: numeric ? 'number' : 'text', step: field.type === 'number' ? '0.01' : undefined, value: value, onChange: (e) => onChange(e.target.value), style: { width: numeric ? 120 : 220 } });
}
function describe(field) {
    const bits = [];
    if (field.min != null)
        bits.push(`${field.min} to ${field.max}`);
    if (field.default !== undefined)
        bits.push(`default ${Array.isArray(field.default) ? (field.default.length ? field.default.map((d) => (typeof d === 'string' ? d : JSON.stringify(d))).join(', ') : 'none') : field.default === '' ? 'none' : String(field.default)}`);
    return bits.join('; ');
}
function FieldRow({ field, value, error, onChange }) {
    const wide = ['list', 'exceptions', 'text'].includes(field.type);
    const Wrap = wide ? StackedRow : Row;
    return (_jsx(Wrap, { label: field.label, description: describe(field), error: error, children: _jsx(FieldInput, { field: field, value: value, onChange: onChange }) }));
}
function formFrom(stored) {
    const parsed = parseConfig(stored);
    const fields = SPEC.groups.flatMap((g) => g.fields);
    return {
        values: Object.fromEntries(fields.map((f) => [f.key, toInput(f, parsed.values[f.key])])),
        repos: parsed.repos.map((r) => Object.fromEntries(SPEC.repo_fields.map((f) => [f.key, toInput(f, r[f.key])]))),
        storedError: parsed.ok ? null : parsed.error,
    };
}
function typed(form) {
    const fields = SPEC.groups.flatMap((g) => g.fields);
    return {
        values: Object.fromEntries(fields.map((f) => [f.key, fromInput(f, form.values[f.key])])),
        repos: form.repos.map((r) => Object.fromEntries(SPEC.repo_fields.map((f) => [f.key, fromInput(f, r[f.key])]))),
    };
}
const githubField = field => ['discover_pull_requests', 'auto_post'].includes(field.key);
function GitHubAccess({ ctx, values, setValue }) {
    async function check() {
        try {
            await send(ctx, buildCommand('sync', { payload: { mode: 'access' } }), 'Checking desktop GitHub access');
        }
        catch (e) {
            failure(e);
        }
    }
    return _jsxs(Group, { title: "GitHub access", children: [_jsx(Row, {
        label: "Desktop account",
        description: "Check the login and desktop grants for saved repositories. Results appear in Status and Activity. This does not start reviews or post anything.",
        children: _jsx(Button, { size: "sm", variant: "outline", onClick: check, children: "Check access" }),
    }), ...globalFields().filter(githubField).map(field => _jsx(FieldRow, {
        field, value: values[field.key], onChange: value => setValue(field.key, value),
    }, field.key))] });
}
function SettingsForm({ ctx, settings, onSaved }) {
    const [form, setForm] = useState(() => formFrom(settings?.config));
    const [saving, setSaving] = useState(false);
    useEffect(() => setForm(formFrom(settings?.config)), [settings?.updated_at]);
    const current = typed(form);
    const checked = validate(buildConfig(current.values, current.repos));
    const setValue = (key, v) => setForm({ ...form, values: { ...form.values, [key]: v } });
    const setRepo = (i, key, v) => setForm({ ...form, repos: form.repos.map((r, j) => (j === i ? { ...r, [key]: v } : r)) });
    const addRepo = () => {
        const blank = repoDefaults('');
        setForm({ ...form, repos: [...form.repos, Object.fromEntries(SPEC.repo_fields.map((f) => [f.key, toInput(f, blank[f.key])]))] });
    };
    const removeRepo = (i) => setForm({ ...form, repos: form.repos.filter((_, j) => j !== i) });
    async function save() {
        const built = settingsArgs({ enabled: settings?.enabled, ...current });
        if (!built.ok)
            return toast.error(`Not saved: ${built.error}`);
        setSaving(true);
        try {
            await ctx.data.call(SURFACE, 'save_settings', built.args);
            toast.success('Settings saved');
            onSaved();
        }
        catch (e) {
            failure(e);
        }
        finally {
            setSaving(false);
        }
    }
    return (_jsxs(_Fragment, { children: [_jsx(GitHubAccess, { ctx, values: form.values, setValue }), form.storedError ? _jsx(ErrorState, { message: `The stored settings are refused: ${form.storedError}` }) : null, _jsxs(Group, { title: `Repositories (${form.repos.length} of ${SPEC.max_repos})`, action: _jsxs("span", { style: { display: 'flex', gap: 8 }, children: [_jsx(Button, { size: "sm", variant: "outline", disabled: form.repos.length >= SPEC.max_repos, onClick: addRepo, children: "Add repository" }), _jsx(Button, { size: "sm", disabled: saving || !checked.ok, onClick: save, children: saving ? 'Saving' : 'Save' })] }), children: [checked.errors[''] || checked.errors.repos ? _jsx(Row, { label: "Not valid", description: checked.errors[''] || checked.errors.repos }) : null, form.repos.length === 0 ? _jsx(EmptyState, { title: "No repository", message: "Only allowlisted repositories are read and reviewed." }) : null, form.repos.map((repo, i) => (_jsx(Group, { title: repo.name || 'New repository', action: _jsx(Button, { size: "sm", variant: "ghost", onClick: () => removeRepo(i), children: "Remove" }), children: SPEC.repo_fields.map((f) => (_jsx(FieldRow, { field: f, value: repo[f.key], error: checked.errors[`repos.${i}.${f.key}`] ?? (f.key === 'name' ? checked.errors[`repos.${i}`] : undefined), onChange: (v) => setRepo(i, f.key, v) }, f.key))) }, i)))] }), SPEC.groups.map((g) => (_jsx(Group, { title: g.title, children: g.fields.filter(f => !githubField(f)).map((f) => _jsx(FieldRow, { field: f, value: form.values[f.key], error: checked.errors[f.key], onChange: (v) => setValue(f.key, v) }, f.key)) }, g.title)))] }));
}
function ReviewerPage({ ctx }) {
    const opts = { pages: 'all', intervalMs: 15_000 };
    const settingsQ = useQuery(ctx, SURFACE, 'get_settings', { args: { settings_id: 'default' }, intervalMs: 30_000 });
    const statusQ = useQuery(ctx, SURFACE, 'get_status', { intervalMs: 15_000 });
    const targetsQ = useQuery(ctx, SURFACE, 'list_targets', opts);
    const draftsQ = useQuery(ctx, SURFACE, 'list_drafts', opts);
    const runsQ = useQuery(ctx, SURFACE, 'list_runs', opts);
    const passesQ = useQuery(ctx, SURFACE, 'list_passes', opts);
    const eventsQ = useQuery(ctx, SURFACE, 'list_events', opts);
    const localQ = useQuery(ctx, SURFACE, 'list_local', opts);
    const queries = [settingsQ, statusQ, targetsQ, draftsQ, runsQ, passesQ, eventsQ, localQ];
    const [selected, setSelected] = useState(null);
    const [tab, setTab] = useState('board');
    const [toggling, setToggling] = useState(false);
    const settings = rows(settingsQ).find((s) => s.settings_id === 'default') ?? null;
    const parsed = parseConfig(settings?.config);
    const repos = allowlist(parsed.repos);
    const targets = rows(targetsQ).filter((t) => repos.includes(String(t.repo ?? '').toLowerCase()));
    const drafts = rows(draftsQ);
    const passes = rows(passesQ);
    const lanes = board(targets, drafts);
    const target = targets.find((t) => t.target_id === selected) ?? null;
    const check = rows(statusQ)[0] ?? null;
    const refresh = () => queries.forEach((q) => q.refresh());
    const error = queries.map((q) => q.error).find(Boolean);
    async function toggle(on) {
        const built = settingsArgs({ enabled: on, values: parsed.values, repos: parsed.repos });
        if (!built.ok || !parsed.ok)
            return toast.error(`The settings are not valid: ${parsed.error ?? built.error}`);
        setToggling(true);
        try {
            await ctx.data.call(SURFACE, 'save_settings', built.args);
            toast.success(on ? 'Reviewer on' : 'Reviewer off');
            refresh();
        }
        catch (e) {
            failure(e);
        }
        finally {
            setToggling(false);
        }
    }
    async function checkNow() {
        try {
            await send(ctx, buildCommand('sync'), 'Checking pull requests');
        }
        catch (e) {
            failure(e);
        }
    }
    return (_jsxs(Page, { title: "Reviewer", description: "Reviews of your local changes before they are pushed, and of pull requests in the repositories you allowlist.", actions: _jsxs("div", { style: { display: 'flex', gap: 8, alignItems: 'center' }, children: [_jsx("span", { style: muted, children: settings?.enabled ? 'On' : 'Off' }), _jsx(Switch, { checked: Boolean(settings?.enabled), disabled: toggling, onCheckedChange: toggle }), _jsx(Button, { size: "sm", variant: "outline", disabled: !settings?.enabled, onClick: checkNow, children: "Check now" }), _jsx(LastUpdated, { at: targetsQ.updatedAt, loading: targetsQ.loading })] }), children: [_jsx(Row, { label: "Status", description: check ? `${check.message} (${when(check.checked_at)})` : 'No check yet.', children: _jsx(Badge, { variant: check?.level === 'error' ? 'destructive' : check?.level === 'info' ? 'success' : 'outline', children: settings?.enabled ? 'On' : 'Off' }) }), error ? _jsx(ErrorState, { message: error, onRetry: refresh }) : null, _jsx(Tabs, { value: tab, onChange: setTab, items: [
                    {
                        value: 'board',
                        label: 'Board',
                        content: (_jsxs("div", { style: { ...column, gap: 12 }, children: [targets.length ? _jsx(Board, { lanes: lanes, selected: selected, onSelect: setSelected }) : _jsx(EmptyState, { title: "Nothing yet", message: "Local working trees you configure and open pull requests in allowlisted repositories appear here." }), target ? _jsx(Dossier, { ctx: ctx, target: target, draft: draftFor(target, drafts), record: recordFor(draftFor(target, drafts), rows(localQ)), passes: passes, onDone: refresh }) : null] })),
                    },
                    { value: 'request', label: 'Review a pull request', content: _jsx(ReviewForm, { ctx: ctx, repos: repos, onDone: refresh }) },
                    { value: 'activity', label: 'Activity', content: _jsx(Activity, { events: sortEvents(rows(eventsQ)), runs: rows(runsQ), drafts: drafts, passes: passes }) },
                    { value: 'settings', label: 'Settings', content: _jsx(SettingsForm, { ctx: ctx, settings: settings, onSaved: refresh }) },
                ] })] }));
}
export default {
    id: 'reviewer',
    name: 'Reviewer',
    description: 'Pull-request review drafts, posted only when you approve them.',
    register(ctx) {
        ctx.registerMany([
            {
                id: 'nav',
                area: NAV_AREA,
                order: 58,
                data: { id: 'reviewer:nav', label: 'Reviewer', icon: 'check', to: { name: 'plugin', pluginId: 'reviewer' }, placement: 'footer', order: 58 },
            },
            { id: 'page', area: PLUGIN_PAGE_AREA, render: () => _jsx(ReviewerPage, { ctx: ctx }) },
        ]);
    },
};
