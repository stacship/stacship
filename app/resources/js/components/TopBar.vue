<script setup lang="ts">
import { Link, usePage } from '@inertiajs/vue3';
import {
    Box,
    Boxes,
    Check,
    CodeXml,
    LogOut,
    Monitor,
    Moon,
    Plug,
    Plus,
    Search,
    Sun,
    Terminal,
    UserRound,
} from '@lucide/vue';
import { ref, watch } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppLogo from '@/components/AppLogo.vue';
import CopyText from '@/components/CopyText.vue';
import ProjectStatusBadge from '@/components/ProjectStatusBadge.vue';
import SwitchMenu from '@/components/SwitchMenu.vue';
import {
    DropdownMenu,
    DropdownMenuContent,
    DropdownMenuItem,
    DropdownMenuLabel,
    DropdownMenuRadioGroup,
    DropdownMenuRadioItem,
    DropdownMenuSeparator,
    DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { themes, useTheme, type Theme } from '@/composables/useTheme';
import { getJson } from '@/lib/http';
import { projectUrl, teamUrl } from '@/lib/navigation';
import { roles, type Project, type Team } from '@/types';

const props = defineProps<{ team?: Team; project?: Project; shortcut: string; isSearching: boolean }>();
const emit = defineEmits<{ search: [] }>();
/** Whether the navigation is shown on a phone. */
const isNavOpen = defineModel<boolean>('nav', { required: true });

const page = usePage();
const isConnecting = ref(false);
const { theme, choose } = useTheme();
const themeIcons = { light: Sun, dark: Moon, system: Monitor };

const opened = ref<'team' | 'project' | 'account'>();
function set(menu: 'team' | 'project' | 'account', isOpen: boolean) {
    if (isOpen) {
        opened.value = menu;
    } else if (opened.value === menu) {
        opened.value = undefined;
    }
}
// Otherwise a menu would stay open behind the search...
watch(
    () => props.isSearching,
    (isSearching) => isSearching && (opened.value = undefined),
);

// `team` in src/http/handlers/command_menu.rs
const projects = ref<{ name: string; reference: string }[]>();
const hasFailed = ref(false);
watch(opened, async (menu) => {
    if (menu !== 'project' || !props.team) {
        return;
    }
    hasFailed.value = false;
    try {
        projects.value = (
            await getJson<{ projects: { name: string; reference: string }[] }>(`${teamUrl(props.team)}/menu`)
        ).projects;
    } catch {
        hasFailed.value = true;
    }
});

const round =
    'border-line text-muted hover:text-ink hover:border-muted/50 flex size-10 shrink-0 cursor-pointer items-center justify-center rounded-full border bg-raised transition-colors md:size-9';
</script>

<template>
    <header
        class="border-line bg-surface z-40 flex flex-wrap items-center gap-x-3 border-b px-4 py-2 md:sticky md:top-0 md:h-14 md:flex-nowrap md:py-0"
    >
        <Link href="/dashboard" class="flex shrink-0 rounded-lg max-md:my-1"><AppLogo compact /></Link>

        <div class="flex min-w-0 items-center gap-1 max-md:order-last max-md:-ml-1.5 max-md:w-full md:gap-2">
            <template v-if="page.props.teams.length > 0">
                <span class="text-muted/40 text-lg max-md:hidden" aria-hidden="true">/</span>
                <SwitchMenu
                    :open="opened === 'team'"
                    :icon="Boxes"
                    :label="team?.name ?? 'Choose a team'"
                    :href="team ? `${teamUrl(team)}/projects` : undefined"
                    action="Switch team"
                    @update:open="set('team', $event)"
                >
                    <template v-if="team" #badge>
                        <AppBadge class="border-line border text-xs! max-lg:hidden">{{
                            roles[team.role].label
                        }}</AppBadge>
                    </template>
                    <DropdownMenuLabel>Teams</DropdownMenuLabel>
                    <DropdownMenuItem v-for="option in page.props.teams" :key="option.slug" as-child>
                        <Link
                            :href="`/teams/${option.slug}/projects`"
                            :aria-current="option.slug === team?.slug || undefined"
                        >
                            <span class="truncate">{{ option.name }}</span>
                            <Check
                                v-if="option.slug === team?.slug"
                                class="ml-auto"
                                stroke-width="1.75"
                                aria-hidden="true"
                            />
                        </Link>
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem as-child>
                        <Link href="/teams/create"><Plus stroke-width="1.75" aria-hidden="true" />New team</Link>
                    </DropdownMenuItem>
                </SwitchMenu>
            </template>
            <template v-if="team && project">
                <span class="text-muted/40 text-lg" aria-hidden="true">/</span>
                <SwitchMenu
                    :open="opened === 'project'"
                    :icon="Box"
                    :label="project.name"
                    :href="projectUrl(team, project.reference)"
                    action="Switch project"
                    @update:open="set('project', $event)"
                >
                    <template v-if="project.status !== 'ready'" #badge>
                        <ProjectStatusBadge :status="project.status" />
                    </template>
                    <DropdownMenuLabel>Projects</DropdownMenuLabel>
                    <!-- This one is known before the others arrive. -->
                    <DropdownMenuItem v-for="option in projects ?? [project]" :key="option.reference" as-child>
                        <Link
                            :href="projectUrl(team, option.reference)"
                            :aria-current="option.reference === project.reference || undefined"
                        >
                            <span class="truncate">{{ option.name }}</span>
                            <Check
                                v-if="option.reference === project.reference"
                                class="ml-auto"
                                stroke-width="1.75"
                                aria-hidden="true"
                            />
                        </Link>
                    </DropdownMenuItem>
                    <p v-if="hasFailed" role="status" class="text-muted px-2.5 py-1.5 text-sm">
                        The other projects couldn't be loaded.
                    </p>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem as-child>
                        <Link :href="`${teamUrl(team)}/projects`">
                            <Boxes stroke-width="1.75" aria-hidden="true" />All projects
                        </Link>
                    </DropdownMenuItem>
                    <DropdownMenuItem v-if="team.can_manage" as-child>
                        <Link :href="`${teamUrl(team)}/projects/create`">
                            <Plus stroke-width="1.75" aria-hidden="true" />New project
                        </Link>
                    </DropdownMenuItem>
                </SwitchMenu>
                <template v-if="team.can_manage && project.status === 'ready'">
                    <button
                        type="button"
                        class="border-line hover:border-muted/50 ml-1 flex h-9 shrink-0 cursor-pointer items-center gap-2 rounded-full border bg-raised px-3.5 text-sm font-medium transition-colors max-md:hidden"
                        @click="isConnecting = true"
                    >
                        <Plug class="text-muted size-4" stroke-width="1.75" aria-hidden="true" />
                        Connect
                    </button>
                    <AppDialog v-model:open="isConnecting" title="Connect your app's folder">
                        <p class="text-muted mb-4 text-sm leading-relaxed">
                            Run this in its repository. It adds what you and your coding agent need to deploy from
                            there.
                        </p>
                        <CopyText what="command" :text="`stacship init --project ${project.reference}`">
                            <AppButton variant="secondary" @click="isConnecting = false">Done</AppButton>
                        </CopyText>
                    </AppDialog>
                </template>
            </template>
        </div>

        <div class="ml-auto flex shrink-0 items-center gap-2">
            <button
                type="button"
                :class="round"
                class="lg:w-52 lg:justify-start lg:gap-2.5 lg:px-3.5"
                aria-label="Search"
                aria-keyshortcuts="Meta+K Control+K"
                aria-haspopup="dialog"
                @click="emit('search')"
            >
                <Search class="size-4 shrink-0" stroke-width="1.75" aria-hidden="true" />
                <span class="text-sm max-lg:hidden" aria-hidden="true">Search…</span>
                <kbd class="ml-auto font-sans text-xs max-lg:hidden" aria-hidden="true">{{ shortcut }}</kbd>
            </button>
            <Link href="/cli" :class="round" class="max-md:hidden" aria-label="Command line" title="Command line">
                <Terminal class="size-4" stroke-width="1.75" aria-hidden="true" />
            </Link>
            <DropdownMenu
                v-if="page.props.user"
                :open="opened === 'account'"
                :modal="false"
                @update:open="set('account', $event)"
            >
                <DropdownMenuTrigger
                    class="bg-ink text-page data-[state=open]:ring-line flex size-10 cursor-pointer items-center justify-center rounded-full text-sm font-medium uppercase transition-shadow hover:ring-4 hover:ring-line data-[state=open]:ring-4 md:size-9"
                    :aria-label="`Account of ${page.props.user.name}`"
                >
                    {{ [...page.props.user.name.trim()][0] }}
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" class="w-60">
                    <div class="px-2.5 py-1.5 text-sm">
                        <p class="truncate font-medium">{{ page.props.user.name }}</p>
                        <p class="text-muted truncate">{{ page.props.user.email }}</p>
                    </div>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem as-child>
                        <Link href="/account"><UserRound stroke-width="1.75" aria-hidden="true" />Account</Link>
                    </DropdownMenuItem>
                    <DropdownMenuItem as-child>
                        <Link href="/cli"><Terminal stroke-width="1.75" aria-hidden="true" />Command line</Link>
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuLabel id="theme">Theme</DropdownMenuLabel>
                    <!-- It stays open, so that they can try each one. -->
                    <DropdownMenuRadioGroup
                        :model-value="theme"
                        aria-labelledby="theme"
                        @update:model-value="choose($event as Theme)"
                    >
                        <DropdownMenuRadioItem
                            v-for="option in themes"
                            :key="option.value"
                            :value="option.value"
                            @select.prevent
                        >
                            <component :is="themeIcons[option.value]" stroke-width="1.75" aria-hidden="true" />
                            {{ option.label }}
                        </DropdownMenuRadioItem>
                    </DropdownMenuRadioGroup>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem as-child>
                        <Link href="/logout" method="post" as="button" class="w-full">
                            <LogOut stroke-width="1.75" aria-hidden="true" />Log out
                        </Link>
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem as-child>
                        <a :href="page.props.source" target="_blank" rel="noreferrer" class="text-muted">
                            <CodeXml stroke-width="1.75" aria-hidden="true" />
                            StacShip {{ page.props.version }}, source code
                        </a>
                    </DropdownMenuItem>
                </DropdownMenuContent>
            </DropdownMenu>
            <button
                v-if="team"
                type="button"
                class="border-line h-10 cursor-pointer rounded-full border bg-raised px-4 text-sm font-medium md:hidden"
                aria-controls="navigation"
                :aria-expanded="isNavOpen"
                @click="isNavOpen = !isNavOpen"
            >
                {{ isNavOpen ? 'Close' : 'Menu' }}
            </button>
        </div>
    </header>
</template>
