<script setup lang="ts">
import { router, usePage } from '@inertiajs/vue3';
import { Activity, ArrowLeftRight, Box, CircleHelp, LogOut, Plus, Table2, Terminal } from '@lucide/vue';
import { computed, ref, watch } from 'vue';

import RunStatusBadge from '@/components/RunStatusBadge.vue';
import {
    CommandDialog,
    CommandEmpty,
    CommandGroup,
    CommandInput,
    CommandItem,
    CommandList,
} from '@/components/ui/command';
import { time } from '@/lib/format';
import { getJson } from '@/lib/http';
import { projectPages, projectUrl, teamPages, teamUrl } from '@/lib/navigation';
import type { Project, Run, Team, WaitingApproval } from '@/types';

/** Of tables, runs and projects, as long as nobody searches. */
const FIRST = 5;

const props = defineProps<{ team?: Team; project?: Project }>();
const open = defineModel<boolean>('open', { required: true });

const page = usePage();
const query = ref('');
const isLoading = ref(false);
const hasFailed = ref(false);

// `team` and `project` in src/http/handlers/command_menu.rs
const projects = ref<{ name: string; reference: string }[]>([]);
const found = ref<{ tables: string[]; runs: Run[]; waiting: WaitingApproval[] }>({ tables: [], runs: [], waiting: [] });

const base = computed(() => (props.team && props.project ? projectUrl(props.team, props.project.reference) : ''));
const pages = computed(() =>
    props.team && props.project ? projectPages(props.team, props.project).flatMap(({ links }) => links) : [],
);
const some = <T>(items: T[]) => (query.value ? items : items.slice(0, FIRST));
const tables = computed(() => some(found.value.tables));
const runs = computed(() => {
    const waiting = new Set(found.value.waiting.map(({ run }) => run));

    return some(found.value.runs.filter(({ id }) => !waiting.has(id)));
});
const otherProjects = computed(() =>
    some(projects.value.filter(({ reference }) => reference !== props.project?.reference)),
);
const otherTeams = computed(() => page.props.teams.filter(({ slug }) => slug !== props.team?.slug));

/** The pages are there at once, and the rest comes when the server has answered. */
async function load() {
    if (!props.team) {
        return;
    }
    isLoading.value = true;
    const answers = await Promise.allSettled([
        getJson<{ projects: typeof projects.value }>(`${teamUrl(props.team)}/menu`).then((answer) => {
            projects.value = answer.projects;
        }),
        ...(props.project?.status === 'ready'
            ? [
                  getJson<typeof found.value>(`${base.value}/menu`).then((answer) => {
                      found.value = answer;
                  }),
              ]
            : []),
    ]);
    hasFailed.value = answers.some(({ status }) => status === 'rejected');
    isLoading.value = false;
}

watch(
    open,
    (isOpen) => {
        query.value = '';
        if (isOpen) {
            void load();
        }
    },
    { immediate: true },
);

function visit(href: string) {
    open.value = false;
    router.visit(href);
}

function logOut() {
    open.value = false;
    router.post('/logout');
}
</script>

<template>
    <CommandDialog v-model:open="open" title="Search">
        <CommandInput
            :placeholder="project ? 'Search pages, tables, runs and projects' : 'Search pages and projects'"
            aria-label="Search"
            @update:model-value="query = $event"
        />
        <CommandList>
            <CommandEmpty>{{ isLoading ? 'Searching…' : `Nothing found for “${query}”.` }}</CommandEmpty>
            <CommandGroup v-if="found.waiting.length > 0" heading="Needs approval">
                <CommandItem
                    v-for="item in found.waiting"
                    :key="`${item.run} ${item.approval}`"
                    :value="`waiting ${item.run} ${item.approval}`"
                    @select="visit(`${base}/runs/${item.run}`)"
                >
                    <CircleHelp stroke-width="1.75" aria-hidden="true" />
                    <span class="truncate font-medium">{{ item.approval }}</span>
                    <span class="text-muted ml-auto truncate font-mono text-xs">{{ item.agent }}</span>
                </CommandItem>
            </CommandGroup>
            <CommandGroup v-if="project" :heading="project.name">
                <CommandItem v-for="link in pages" :key="link.href" :value="link.href" @select="visit(link.href)">
                    <component :is="link.icon" stroke-width="1.75" aria-hidden="true" />
                    {{ link.label }}
                </CommandItem>
            </CommandGroup>
            <CommandGroup v-if="tables.length > 0" heading="Tables">
                <CommandItem
                    v-for="table in tables"
                    :key="table"
                    :value="`table ${table}`"
                    @select="visit(`${base}/tables?table=${encodeURIComponent(table)}`)"
                >
                    <Table2 stroke-width="1.75" aria-hidden="true" />
                    <span class="truncate font-mono">{{ table }}</span>
                </CommandItem>
            </CommandGroup>
            <CommandGroup v-if="runs.length > 0" heading="Newest runs">
                <CommandItem
                    v-for="run in runs"
                    :key="run.id"
                    :value="`run ${run.id}`"
                    @select="visit(`${base}/runs/${run.id}`)"
                >
                    <Activity stroke-width="1.75" aria-hidden="true" />
                    <span class="truncate font-mono">{{ run.agent }}</span>
                    <span class="text-muted ml-auto text-xs whitespace-nowrap max-sm:hidden">
                        {{ time(run.created_at) }}
                    </span>
                    <span class="max-sm:ml-auto"><RunStatusBadge :status="run.status" /></span>
                </CommandItem>
            </CommandGroup>
            <CommandGroup v-if="team && (otherProjects.length > 0 || team.can_manage)" heading="Projects">
                <CommandItem
                    v-for="other in otherProjects"
                    :key="other.reference"
                    :value="`project ${other.reference}`"
                    @select="visit(projectUrl(team, other.reference))"
                >
                    <Box stroke-width="1.75" aria-hidden="true" />
                    <span class="truncate">{{ other.name }}</span>
                </CommandItem>
                <CommandItem
                    v-if="team.can_manage"
                    value="new project"
                    @select="visit(`${teamUrl(team)}/projects/create`)"
                >
                    <Plus stroke-width="1.75" aria-hidden="true" />
                    New project
                </CommandItem>
            </CommandGroup>
            <CommandGroup v-if="team" :heading="team.name">
                <CommandItem
                    v-for="link in teamPages(team)"
                    :key="link.href"
                    :value="link.href"
                    @select="visit(link.href)"
                >
                    <component :is="link.icon" stroke-width="1.75" aria-hidden="true" />
                    {{ link.label }}
                </CommandItem>
            </CommandGroup>
            <CommandGroup heading="Account">
                <CommandItem
                    v-for="other in otherTeams"
                    :key="other.slug"
                    :value="`team ${other.slug}`"
                    @select="visit(`/teams/${other.slug}/projects`)"
                >
                    <ArrowLeftRight stroke-width="1.75" aria-hidden="true" />
                    <span class="truncate">Switch to {{ other.name }}</span>
                </CommandItem>
                <CommandItem value="new team" @select="visit('/teams/create')">
                    <Plus stroke-width="1.75" aria-hidden="true" />
                    New team
                </CommandItem>
                <CommandItem value="command line" @select="visit('/cli')">
                    <Terminal stroke-width="1.75" aria-hidden="true" />
                    Command line
                </CommandItem>
                <CommandItem value="log out" @select="logOut">
                    <LogOut stroke-width="1.75" aria-hidden="true" />
                    Log out
                </CommandItem>
            </CommandGroup>
        </CommandList>
        <p v-if="hasFailed" role="status" class="border-line text-muted border-t px-4.5 py-3 text-sm">
            Some results couldn't be loaded. Close this and open it again to retry.
        </p>
    </CommandDialog>
</template>
