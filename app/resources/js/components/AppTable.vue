<script setup lang="ts" generic="Row extends { id: string | number }">
defineProps<{
    /** On a phone, a `wide` column is left out. */
    columns: { key: string; label: string; numeric?: boolean; wide?: boolean }[];
    rows: Row[];
    empty?: string;
}>();
</script>

<template>
    <div class="overflow-x-auto">
        <table class="w-full text-left text-sm">
            <thead>
                <tr class="border-line text-muted border-b">
                    <th
                        v-for="column in columns"
                        :key="column.key"
                        scope="col"
                        class="py-3 pr-4 font-normal last:pr-0"
                        :class="{ 'text-right': column.numeric, 'max-sm:hidden': column.wide }"
                    >
                        {{ column.label }}
                    </th>
                </tr>
            </thead>
            <tbody>
                <tr v-for="row in rows" :key="row.id" class="border-line border-b last:border-0">
                    <td
                        v-for="column in columns"
                        :key="column.key"
                        class="py-3 pr-4 last:pr-0"
                        :class="{ 'text-right tabular-nums': column.numeric, 'max-sm:hidden': column.wide }"
                    >
                        <slot :name="column.key" :row="row">{{ row[column.key as keyof Row] }}</slot>
                    </td>
                </tr>
                <tr v-if="rows.length === 0">
                    <td :colspan="columns.length" class="text-muted py-10 text-center">
                        {{ empty ?? 'Nothing here yet' }}
                    </td>
                </tr>
            </tbody>
        </table>
    </div>
</template>
