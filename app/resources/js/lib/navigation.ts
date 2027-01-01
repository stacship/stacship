import {
    Activity,
    ArchiveRestore,
    Bot,
    Boxes,
    Folder,
    Gauge,
    History,
    House,
    KeyRound,
    Layers,
    ListTodo,
    Lock,
    Settings,
    SquareCode,
    Table2,
    Users,
} from '@lucide/vue';
import type { Component } from 'vue';

import type { Project, Team } from '@/types';

export type Destination = { label: string; href: string; icon: Component };
export type Group = { label?: string; links: Destination[] };

export const teamUrl = (team: Team) => `/teams/${team.slug}`;
export const projectUrl = (team: Team, reference: string) => `${teamUrl(team)}/projects/${reference}`;

/** The pages of a team, for the sidebar and the ⌘K menu. */
export const teamPages = (team: Team): Destination[] => [
    { label: 'Projects', href: `${teamUrl(team)}/projects`, icon: Boxes },
    { label: 'Usage', href: `${teamUrl(team)}/usage`, icon: Gauge },
    { label: 'Members', href: `${teamUrl(team)}/members`, icon: Users },
    // It has everyone's addresses...
    ...(team.can_manage ? [{ label: 'Activity', href: `${teamUrl(team)}/activity`, icon: History }] : []),
    { label: 'Settings', href: `${teamUrl(team)}/settings`, icon: Settings },
];

/** The pages of a project that `team`'s member may open, for the sidebar and the ⌘K menu. */
export function projectPages(team: Team, project: Project): Group[] {
    const url = projectUrl(team, project.reference);
    // Until the database is there, a project only has its overview and its keys...
    const isReady = project.status === 'ready';
    const link = (label: string, path: string, icon: Component, isShown = isReady) =>
        isShown ? [{ label, href: `${url}${path}`, icon }] : [];

    return [
        { links: [...link('Overview', '', House, true), ...link('Usage', '/usage', Gauge)] },
        {
            label: 'Data',
            links: [
                ...link('Tables', '/tables', Table2),
                ...link('SQL', '/sql', SquareCode, isReady && team.can_manage),
                ...link('Migrations', '/migrations', Layers),
                ...link('Files', '/files', Folder),
                ...link('Backups', '/backups', ArchiveRestore, isReady || project.status === 'restoring'),
            ],
        },
        {
            label: 'Work',
            links: [
                ...link('Agents', '/agents', Bot),
                ...link('Runs', '/runs', Activity),
                ...link('Jobs', '/jobs', ListTodo),
            ],
        },
        {
            label: 'Access',
            links: [
                ...link('Users', '/users', Users),
                ...link('API keys', '/keys', KeyRound, project.status !== 'deleted'),
                ...link('Secrets', '/secrets', Lock),
            ],
        },
    ].filter(({ links }) => links.length > 0);
}
