<script setup lang="ts">
import { router } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import AppSelect from '@/components/AppSelect.vue';
import AppTable from '@/components/AppTable.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import AppShell from '@/layouts/AppShell.vue';
import { bytes, count, space, time } from '@/lib/format';
import type { Bucket, Project, Space, StoredFile, Team } from '@/types';

const props = defineProps<{
    team: Team;
    project: Project;
    storage: Space;
    buckets: Bucket[];
    bucket: string | null;
    prefix: string;
    is_first_page: boolean;
    files: StoredFile[];
    next: string | null;
}>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/files`;
const shown = computed(() => props.buckets.find(({ name }) => name === props.bucket));
const prefix = ref(props.prefix);

function show(bucket: string, prefix = '', after = '') {
    router.get(url, { bucket, ...(prefix && { prefix }), ...(after && { after }) }, { preserveScroll: true });
}

const address = (file: StoredFile, action = '') =>
    `${url}${action}?${new URLSearchParams({ bucket: props.bucket ?? '', path: file.path })}`;
const limits = (bucket: Bucket) =>
    `Up to ${bytes(bucket.max_size)} for each file, ${bucket.types.length > 0 ? `only ${bucket.types.join(', ')}` : 'any type'}.`;
</script>

<template>
    <AppShell title="Files" :description="`${space(storage)} used`" :team="team" :project="project">
        <div class="grid grid-cols-1 gap-6">
            <AppCard v-if="storage.almost_full" title="The storage is almost full" class="border-warning!">
                <p class="text-muted text-sm leading-relaxed">
                    Once it's full, the app can't take new files. Everything that's there stays.
                </p>
            </AppCard>
            <AppCard v-if="buckets.length === 0" title="No buckets yet">
                <p class="text-muted text-sm leading-relaxed">
                    Files are in buckets. Add <code class="font-mono">[buckets.photos]</code> to
                    <code class="font-mono">stacship.toml</code> and policies for
                    <code class="font-mono">storage.files</code>, then run
                    <code class="font-mono">stacship deploy</code>.
                </p>
            </AppCard>
            <AppCard v-else>
                <form
                    class="grid items-end gap-3 sm:grid-cols-[14rem_1fr_auto]"
                    role="search"
                    @submit.prevent="show(bucket ?? '', prefix)"
                >
                    <AppSelect
                        :model-value="bucket ?? ''"
                        label="Bucket"
                        :options="buckets.map(({ name }) => ({ value: name, label: name }))"
                        @update:model-value="show($event as string)"
                    />
                    <AppInput
                        v-model="prefix"
                        label="Path starts with"
                        type="search"
                        autocomplete="off"
                        spellcheck="false"
                    />
                    <AppButton type="submit" variant="secondary">Find</AppButton>
                </form>
                <div v-if="shown" class="text-muted mt-3 mb-2 flex flex-wrap items-center gap-2 text-sm">
                    <AppBadge v-if="shown.public" tone="warning">Everyone can read</AppBadge>
                    <AppBadge v-if="shown.removed" tone="danger">Not in stacship.toml</AppBadge>
                    <p>
                        {{ shown.files === 1 ? '1 file' : `${count(shown.files)} files` }}, {{ bytes(shown.size) }}.
                        {{ shown.removed ? 'It takes no new files.' : limits(shown) }}
                    </p>
                </div>
                <AppTable
                    :columns="[
                        { key: 'path', label: 'File' },
                        { key: 'size', label: 'Size', numeric: true, wide: true },
                        { key: 'updated_at', label: 'Saved', wide: true },
                        { key: 'actions', label: '' },
                    ]"
                    :rows="files"
                    :empty="props.prefix ? 'No paths start with this.' : 'No files here yet.'"
                >
                    <template #path="{ row }">
                        <p class="font-medium sm:min-w-40 wrap-anywhere whitespace-pre-wrap">{{ row.path }}</p>
                        <p class="text-muted wrap-anywhere">{{ row.type }}</p>
                        <p class="text-muted sm:hidden">{{ bytes(row.size) }}, {{ time(row.updated_at) }}</p>
                    </template>
                    <template #size="{ row }">
                        <span class="whitespace-nowrap">{{ bytes(row.size) }}</span>
                    </template>
                    <template #updated_at="{ row }">
                        <span class="whitespace-nowrap">{{ time(row.updated_at) }}</span>
                    </template>
                    <template #actions="{ row }">
                        <div class="flex items-center justify-end gap-3">
                            <a
                                :href="address(row, '/open')"
                                target="_blank"
                                rel="noreferrer"
                                class="font-medium underline"
                                :aria-label="`Open ${row.path}`"
                                >Open</a
                            >
                            <ConfirmDelete
                                v-if="team.can_manage"
                                title="Delete this file?"
                                action="Delete file"
                                :url="address(row)"
                            >
                                <template #trigger="{ show: ask }">
                                    <AppButton
                                        variant="danger"
                                        size="sm"
                                        :aria-label="`Delete ${row.path}`"
                                        @click="ask"
                                    >
                                        Delete
                                    </AppButton>
                                </template>
                                <span class="text-ink wrap-anywhere">{{ row.path }}</span> can't be restored.
                            </ConfirmDelete>
                        </div>
                    </template>
                </AppTable>
                <div v-if="!is_first_page || next" class="mt-4 flex justify-end gap-2">
                    <AppButton
                        variant="secondary"
                        size="sm"
                        :disabled="is_first_page"
                        @click="show(bucket ?? '', props.prefix)"
                    >
                        First page
                    </AppButton>
                    <AppButton
                        variant="secondary"
                        size="sm"
                        :disabled="!next"
                        @click="show(bucket ?? '', props.prefix, next ?? '')"
                    >
                        Next
                    </AppButton>
                </div>
            </AppCard>
        </div>
    </AppShell>
</template>
