<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import DataGrid from '@/components/DataGrid.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { Project, SqlOutput, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; outputs?: SqlOutput[] | null; error?: string | null }>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/sql`;
const form = useForm({ sql: '' });

function run() {
    if (!form.processing) {
        form.post(url, { preserveState: true, preserveScroll: true });
    }
}

const rowCount = (count: number) => (count === 1 ? '1 row' : `${count.toLocaleString()} rows`);
</script>

<template>
    <AppShell
        title="SQL"
        description="Runs as the owner of your tables, so policies don't apply. If one statement fails, none take effect."
        :team="team"
        :project="project"
    >
        <div class="grid grid-cols-1 gap-6">
            <AppCard>
                <form class="grid gap-4" @submit.prevent="run">
                    <textarea
                        v-model="form.sql"
                        aria-label="SQL"
                        required
                        rows="8"
                        spellcheck="false"
                        autocapitalize="off"
                        placeholder="SELECT * FROM menus LIMIT 10;"
                        class="border-line placeholder:text-muted min-h-32 w-full resize-y rounded-[10px] border bg-raised p-3 font-mono text-sm"
                        @keydown.enter.ctrl.prevent="run"
                        @keydown.enter.meta.prevent="run"
                    />
                    <p v-if="form.errors.sql" role="alert" class="text-danger text-sm">{{ form.errors.sql }}</p>
                    <div class="flex flex-wrap items-center gap-x-4 gap-y-2">
                        <AppButton type="submit" :disabled="form.processing">
                            {{ form.processing ? 'Running…' : 'Run' }}
                        </AppButton>
                        <p class="text-muted text-sm">
                            Changes you want to keep in your project's files belong in a migration.
                        </p>
                    </div>
                </form>
            </AppCard>

            <p
                v-if="error"
                role="alert"
                class="bg-danger-soft text-danger rounded-lg px-4 py-3 font-mono text-sm break-words whitespace-pre-wrap"
            >
                {{ error.replace(/^line/, 'Line') }}. Nothing was changed.
            </p>
            <div v-else-if="outputs" role="status" class="grid grid-cols-1 gap-4">
                <p v-if="outputs.length === 0" class="text-muted text-sm">There was nothing to run.</p>
                <template v-for="(output, index) in outputs" :key="index">
                    <p v-if="'affected' in output" class="text-muted text-sm">
                        Done.
                        {{ output.affected > 0 ? `${rowCount(output.affected)} affected.` : '' }}
                    </p>
                    <div v-else class="grid grid-cols-1 gap-2">
                        <DataGrid
                            :columns="output.columns.map((name) => ({ name }))"
                            :rows="output.rows"
                            :label="`Result ${index + 1}`"
                        />
                        <p class="text-muted text-sm">
                            {{ rowCount(output.total)
                            }}{{ output.total > output.rows.length ? `, showing the first ${output.rows.length}` : '' }}
                        </p>
                    </div>
                </template>
            </div>
        </div>
    </AppShell>
</template>
