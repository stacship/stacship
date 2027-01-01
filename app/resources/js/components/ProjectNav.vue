<script setup lang="ts">
import { usePage } from '@inertiajs/vue3';
import { ChevronDown } from '@lucide/vue';
import { computed, useId } from 'vue';

import SideLink from '@/components/SideLink.vue';
import { useClosedGroups } from '@/composables/useClosedGroups';
import { projectPages, projectUrl } from '@/lib/navigation';
import type { Project, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project }>();

const page = usePage();
const id = useId();
const { closed, toggle } = useClosedGroups();

const overview = computed(() => projectUrl(props.team, props.project.reference));
const current = computed(() => page.url.split('?')[0]);
// A run's page belongs to "Runs" and the sign-in settings to "Users", but every page is below the overview's address...
const isCurrent = (href: string) =>
    current.value === href || (href !== overview.value && current.value.startsWith(`${href}/`));

const groups = computed(() =>
    projectPages(props.team, props.project).map(({ label, links }) => {
        const isOpen = !label || !closed.value.includes(label);

        return {
            label,
            isOpen,
            // A closed group still shows where you are...
            links: links.map((link) => {
                const isActive = isCurrent(link.href);

                return { ...link, isActive, isShown: isOpen || isActive };
            }),
        };
    }),
);
</script>

<template>
    <nav aria-label="Project" class="grid gap-y-4">
        <div v-for="group in groups" :key="group.label ?? 'overview'">
            <button
                v-if="group.label"
                type="button"
                class="group/heading text-muted hover:text-ink mb-0.5 flex h-9 w-full cursor-pointer items-center justify-between rounded-lg px-2.5 text-xs font-medium transition-colors md:h-7"
                :aria-expanded="group.isOpen"
                :aria-controls="`${id}-${group.label}`"
                @click="toggle(group.label)"
            >
                {{ group.label }}
                <ChevronDown
                    class="ease-smooth size-3.5 transition-transform duration-250 group-aria-[expanded=false]/heading:-rotate-90"
                    aria-hidden="true"
                />
            </button>
            <ul :id="`${id}-${group.label ?? 'overview'}`" :aria-label="group.label">
                <li
                    v-for="link in group.links"
                    :key="link.href"
                    class="ease-smooth grid transition-[grid-template-rows,opacity] duration-250"
                    :class="link.isShown ? 'grid-rows-[1fr]' : 'grid-rows-[0fr] opacity-0'"
                    :inert="!link.isShown"
                >
                    <div class="min-h-0 overflow-hidden">
                        <SideLink :href="link.href" :icon="link.icon" :current="link.isActive" class="mb-0.5">
                            {{ link.label }}
                        </SideLink>
                    </div>
                </li>
            </ul>
        </div>
    </nav>
</template>
