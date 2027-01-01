<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppTable from '@/components/AppTable.vue';
import { usePollWhile } from '@/composables/usePollWhile';
import AppShell from '@/layouts/AppShell.vue';
import { bytes, time } from '@/lib/format';
import type { Backup, BackupOverview, Project, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; overview: BackupOverview }>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}`;
const running = computed(() => props.overview.restores.find(({ status }) => status === 'running'));
const badges = {
    running: { tone: 'running', label: 'Restoring' },
    done: { tone: 'success', label: 'Restored' },
    failed: { tone: 'danger', label: 'Failed' },
} as const;

const open = ref(false);
const chosen = ref<Backup>();
const form = useForm({ backup: 0 });

function choose(backup: Backup) {
    chosen.value = backup;
    form.clearErrors();
    open.value = true;
}

function restore() {
    form.transform(() => ({ backup: chosen.value?.id })).post(`${url}/restores`, {
        preserveScroll: true,
        onSuccess: () => (open.value = false),
    });
}

/** What was there before a restore, as long as it's kept. */
const before = (id: number | null) => props.overview.backups.find((backup) => backup.id === id);

usePollWhile(() => running.value !== undefined, ['overview', 'project']);
</script>

<template>
    <AppShell title="Backups" :team="team" :project="project">
        <div class="grid grid-cols-1 gap-6">
            <AppCard v-if="running" :title="`Restoring the backup of ${time(running.backup_taken_at)}`">
                <p class="text-muted max-w-[65ch] text-sm leading-relaxed">
                    The project goes on while the backup is prepared. Then it stops for some seconds, and what's there
                    at that moment is kept for 7 days. If something goes wrong, nothing changes.
                </p>
            </AppCard>

            <AppCard
                title="Backups"
                :description="`StacShip copies the database once a day, when something changed. You can go back ${overview.days} days.`"
            >
                <AppTable
                    :columns="[
                        { key: 'taken_at', label: 'State of' },
                        { key: 'database_size', label: 'Database', numeric: true, wide: true },
                        { key: 'actions', label: '' },
                    ]"
                    :rows="overview.backups"
                    :empty="
                        overview.available
                            ? 'No backup yet. The first one is made within an hour.'
                            : 'This server has no storage for backups.'
                    "
                >
                    <template #taken_at="{ row }">
                        <p class="font-medium">{{ time(row.taken_at) }}</p>
                        <p v-if="row.why === 'before_restore'" class="text-muted">Before a restore</p>
                    </template>
                    <template #database_size="{ row }">{{ bytes(row.database_size) }}</template>
                    <template #actions="{ row }">
                        <div v-if="team.can_manage" class="text-right">
                            <AppButton
                                variant="secondary"
                                size="sm"
                                :disabled="running !== undefined"
                                @click="choose(row)"
                            >
                                Restore
                            </AppButton>
                        </div>
                    </template>
                </AppTable>
                <p class="text-muted mt-4 max-w-[65ch] text-sm leading-relaxed">
                    A backup has the tables, their rows, the policies and the app's users. Files aren't part of it, so
                    one that was deleted can't come back.
                </p>
            </AppCard>

            <AppCard v-if="overview.restores.length > 0" title="Restores">
                <AppTable
                    :columns="[
                        { key: 'backup_taken_at', label: 'Backup' },
                        { key: 'status', label: 'Status' },
                        { key: 'requested_by', label: 'By', wide: true },
                        { key: 'actions', label: '' },
                    ]"
                    :rows="overview.restores"
                >
                    <template #backup_taken_at="{ row }">
                        <p class="font-medium">{{ time(row.backup_taken_at) }}</p>
                        <p v-if="row.problem" class="text-muted max-w-[65ch] wrap-anywhere">{{ row.problem }}</p>
                        <p v-else-if="row.missing_files" class="text-muted">
                            {{ row.missing_files }}
                            {{
                                row.missing_files === 1
                                    ? 'file was deleted since, and is'
                                    : 'files were deleted since, and are'
                            }}
                            missing.
                        </p>
                    </template>
                    <template #status="{ row }">
                        <AppBadge :tone="badges[row.status].tone">{{ badges[row.status].label }}</AppBadge>
                    </template>
                    <template #requested_by="{ row }">
                        <p class="break-all">{{ row.requested_by }}</p>
                        <p class="text-muted">{{ time(row.finished_at ?? row.created_at) }}</p>
                    </template>
                    <template #actions="{ row }">
                        <div
                            v-if="team.can_manage && row.status === 'done' && before(row.before_id)"
                            class="text-right"
                        >
                            <AppButton
                                variant="secondary"
                                size="sm"
                                :disabled="running !== undefined"
                                @click="choose(before(row.before_id)!)"
                            >
                                Undo
                            </AppButton>
                        </div>
                    </template>
                </AppTable>
            </AppCard>
        </div>

        <AppDialog v-model:open="open" :title="`Restore the state of ${chosen ? time(chosen.taken_at) : ''}?`">
            <form class="grid gap-5" @submit.prevent="restore">
                <div class="text-muted grid gap-3 text-sm leading-relaxed">
                    <p>
                        The whole database goes back to that moment, with its tables, rows and users. What was added or
                        changed since is gone from the app.
                    </p>
                    <p>
                        What's there now is kept for 7 days, so you can undo this. The app's users have to sign in
                        again.
                    </p>
                </div>
                <p v-if="form.errors.backup" role="alert" class="text-danger text-sm">{{ form.errors.backup }}</p>
                <div class="flex justify-end gap-2">
                    <AppButton variant="secondary" @click="open = false">Cancel</AppButton>
                    <AppButton type="submit" variant="danger" :disabled="form.processing">Restore</AppButton>
                </div>
            </form>
        </AppDialog>
    </AppShell>
</template>
