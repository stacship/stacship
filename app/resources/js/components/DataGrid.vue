<script setup lang="ts">
// Rows whose columns are only known at run time. For fixed columns, use AppTable.
defineProps<{ columns: { name: string; data_type?: string }[]; rows: (string | null)[][]; label: string }>();
</script>

<template>
    <div class="border-line overflow-x-auto rounded-[10px] border" tabindex="0" role="region" :aria-label="label">
        <table class="w-full text-left font-mono text-sm">
            <thead class="bg-surface">
                <tr class="border-line border-b">
                    <th
                        v-for="(column, index) in columns"
                        :key="index"
                        scope="col"
                        class="px-3 py-2 font-medium whitespace-nowrap"
                    >
                        {{ column.name }}
                        <span v-if="column.data_type" class="text-muted font-normal">{{ column.data_type }}</span>
                    </th>
                </tr>
            </thead>
            <tbody>
                <tr v-for="(row, index) in rows" :key="index" class="border-line border-b last:border-0">
                    <td
                        v-for="(value, column) in row"
                        :key="column"
                        class="max-w-xs truncate px-3 py-2"
                        :title="value ?? undefined"
                    >
                        <span v-if="value === null" class="text-muted">null</span>
                        <template v-else>{{ value }}</template>
                    </td>
                </tr>
                <tr v-if="rows.length === 0">
                    <td :colspan="Math.max(columns.length, 1)" class="text-muted px-3 py-8 text-center font-sans">
                        No rows
                    </td>
                </tr>
            </tbody>
        </table>
    </div>
</template>
