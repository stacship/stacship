<script setup lang="ts">
import { Head, Link, usePage } from '@inertiajs/vue3';
import { computed, defineAsyncComponent, ref } from 'vue';

import ProjectNav from '@/components/ProjectNav.vue';
import SideLink from '@/components/SideLink.vue';
import TopBar from '@/components/TopBar.vue';
import { useMenuShortcut } from '@/composables/useMenuShortcut';
import { teamPages } from '@/lib/navigation';
import type { Project, Team } from '@/types';

// Loaded when someone opens it for the first time.
const CommandMenu = defineAsyncComponent(() => import('@/components/CommandMenu.vue'));

/** `code` is for titles that are names in code, such as an agent's. */
const props = defineProps<{
    title: string;
    description?: string;
    team?: Team;
    project?: Project;
    back?: { label: string; href: string };
    code?: boolean;
}>();

const page = usePage();
const nav = computed(() => (props.team ? teamPages(props.team) : []));
const isActive = (href: string) => page.url === href || page.url.startsWith(`${href}/`);
const tab = computed(() =>
    props.project && props.project.name !== props.title ? `${props.title} · ${props.project.name}` : props.title,
);

// Only on a phone, where the navigation is behind a button.
const isOpen = ref(false);

const isMenuOpen = ref(false);
const wasMenuOpened = ref(false);
function openMenu() {
    wasMenuOpened.value = true;
    isMenuOpen.value = true;
    isOpen.value = false;
}
const shortcut = useMenuShortcut(() => (isMenuOpen.value ? (isMenuOpen.value = false) : openMenu()));
</script>

<template>
    <Head :title="tab" />
    <div class="min-h-screen">
        <TopBar
            v-model:nav="isOpen"
            :team="team"
            :project="project"
            :shortcut="shortcut"
            :is-searching="isMenuOpen"
            @search="openMenu"
        />
        <div :class="{ 'md:grid md:grid-cols-[14.5rem_1fr]': team }">
            <aside
                v-if="team"
                id="navigation"
                class="border-line bg-surface ease-smooth border-b p-4 transition-[opacity,translate] duration-250 max-md:starting:-translate-y-2 max-md:starting:opacity-0 md:sticky md:top-14 md:block md:h-[calc(100dvh-3.5rem)] md:overflow-y-auto md:border-r md:border-b-0"
                :class="{ 'max-md:hidden': !isOpen }"
            >
                <ProjectNav v-if="project" :team="team" :project="project" />
                <nav v-else aria-label="Main">
                    <ul class="grid gap-0.5">
                        <li v-for="item in nav" :key="item.href">
                            <SideLink :href="item.href" :icon="item.icon" :current="isActive(item.href)">
                                {{ item.label }}
                            </SideLink>
                        </li>
                    </ul>
                </nav>
            </aside>
            <main class="min-w-0 px-5 pt-8 pb-16 md:px-10 md:pt-10">
                <div class="mx-auto max-w-5xl">
                    <p
                        v-if="page.flash.toast"
                        role="status"
                        class="bg-success-soft text-success mb-6 rounded-lg px-3 py-2 text-sm"
                    >
                        {{ page.flash.toast }}
                    </p>
                    <p
                        v-if="page.props.user && !page.props.user.confirmed"
                        class="border-line mb-6 rounded-lg border bg-raised px-3 py-2 text-sm"
                    >
                        Confirm {{ page.props.user.email }} before you create a project or invite someone.
                        <Link href="/verify-email" class="underline underline-offset-4">Send the link again</Link>
                    </p>
                    <div
                        v-if="team?.suspended"
                        role="status"
                        class="bg-danger-soft text-danger mb-6 rounded-lg px-3 py-2 text-sm leading-relaxed"
                    >
                        <p class="font-medium">{{ team.name }} is suspended.</p>
                        <p>
                            {{ team.suspended }} Nothing in its projects runs, and all data is kept. Its owners can
                            answer the email that we sent.
                        </p>
                    </div>
                    <Link
                        v-if="back"
                        :href="back.href"
                        class="text-muted hover:text-ink mb-3 inline-block text-sm underline-offset-4 transition-colors hover:underline"
                    >
                        {{ back.label }}
                    </Link>
                    <header class="mb-7 flex min-h-10 flex-wrap items-start justify-between gap-x-6 gap-y-4">
                        <div class="min-w-0">
                            <div class="flex min-h-10 flex-wrap items-center gap-x-3 gap-y-1">
                                <h1
                                    class="min-w-0 font-medium wrap-anywhere"
                                    :class="code ? 'font-mono text-2xl tracking-tight' : 'text-3xl tracking-[-0.03em]'"
                                >
                                    {{ title }}
                                </h1>
                                <slot name="status" />
                            </div>
                            <p v-if="description" class="text-muted mt-1 max-w-[65ch] text-sm leading-relaxed">
                                {{ description }}
                            </p>
                        </div>
                        <div v-if="$slots.actions" class="flex min-h-10 items-center gap-2">
                            <slot name="actions" />
                        </div>
                    </header>
                    <slot />
                </div>
            </main>
        </div>
        <CommandMenu v-if="wasMenuOpened" v-model:open="isMenuOpen" :team="team" :project="project" />
    </div>
</template>
