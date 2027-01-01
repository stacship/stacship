<script setup lang="ts">
import { computed, ref, useId } from 'vue';

const props = defineProps<{
    title: string;
    days: { day: string; value: number; note?: string }[];
    format: (value: number) => string;
    /** Steps that read well in the unit, such as 60 for seconds. */
    unit?: number;
}>();

const id = useId();
const active = ref<number | null>(null);
const shown = computed(() => (active.value === null ? null : props.days[active.value]));
const date = (day: string) =>
    new Date(`${day}T12:00:00`).toLocaleDateString(undefined, { day: 'numeric', month: 'short' });

/** The first round number that is above every bar. */
const top = computed(() => {
    const unit = props.unit ?? 1;
    const most = Math.max(...props.days.map(({ value }) => value)) / unit;
    const size = 10 ** Math.floor(Math.log10(Math.max(most, 2)));

    return ([1, 2, 4, 6, 10].find((step) => step * size >= most) ?? 10) * size * unit;
});
const move = (step: number) => {
    const last = props.days.length - 1;
    active.value = Math.min(last, Math.max(0, (active.value ?? last + (step < 0 ? 1 : 0)) + step));
};
</script>

<template>
    <figure :aria-labelledby="id" class="grid gap-3 text-sm">
        <figcaption :id="id" class="font-medium">{{ title }}</figcaption>
        <div class="grid grid-cols-[auto_1fr] gap-x-3">
            <div
                class="text-muted flex h-36 flex-col justify-between text-right text-xs tabular-nums"
                aria-hidden="true"
            >
                <span class="-translate-y-1/2">{{ format(top) }}</span>
                <span>{{ format(top / 2) }}</span>
                <span class="translate-y-1/2">0</span>
            </div>
            <!-- The arrow keys show the same as the mouse, and the table below has it all. -->
            <div
                class="relative h-36 rounded-sm outline-offset-4"
                role="group"
                tabindex="0"
                :aria-label="`${title}. Use the arrow keys to go through the days.`"
                @keydown.left.prevent="move(-1)"
                @keydown.right.prevent="move(1)"
                @keydown.esc="active = null"
                @blur="active = null"
                @pointerleave="active = null"
            >
                <div class="absolute inset-0 flex flex-col justify-between" aria-hidden="true">
                    <span v-for="line in 3" :key="line" class="border-line border-t" />
                </div>
                <div class="absolute inset-0 flex" aria-hidden="true">
                    <div
                        v-for="({ day, value }, index) in days"
                        :key="day"
                        class="flex min-w-0 flex-1 items-end justify-center px-px"
                        @pointerenter="active = index"
                        @pointerdown="active = index"
                    >
                        <div
                            v-if="value > 0"
                            class="w-full max-w-6 rounded-t transition-colors"
                            :class="active === null || active === index ? 'bg-ink' : 'bg-muted'"
                            :style="{ height: `${(value / top) * 100}%`, minHeight: '2px' }"
                        />
                    </div>
                </div>
                <div
                    v-if="shown && active !== null"
                    class="border-line shadow-float pointer-events-none absolute -top-2 z-10 rounded-lg border bg-raised px-3 py-2 whitespace-nowrap"
                    :style="
                        active < days.length / 2
                            ? { left: `${((active + 1.5) / days.length) * 100}%` }
                            : { right: `${((days.length - active + 0.5) / days.length) * 100}%` }
                    "
                    aria-live="polite"
                >
                    <p class="font-medium tabular-nums">{{ format(shown.value) }}</p>
                    <p class="text-muted">{{ date(shown.day) }}</p>
                    <p v-if="shown.note" class="text-muted">{{ shown.note }}</p>
                </div>
            </div>
            <div class="text-muted col-start-2 mt-2 flex justify-between text-xs" aria-hidden="true">
                <span>{{ date(days[0].day) }}</span>
                <span>Today</span>
            </div>
        </div>
        <details>
            <summary class="text-muted hover:text-ink w-fit cursor-pointer">Show as a table</summary>
            <table class="mt-2 w-full max-w-sm">
                <thead class="text-muted text-left">
                    <tr>
                        <th scope="col" class="py-1 font-normal">Day</th>
                        <th scope="col" class="py-1 text-right font-normal">{{ title }}</th>
                    </tr>
                </thead>
                <tbody>
                    <tr v-for="{ day, value, note } in [...days].reverse()" :key="day" class="border-line border-t">
                        <th scope="row" class="py-1 text-left font-normal">{{ date(day) }}</th>
                        <td class="py-1 text-right tabular-nums">
                            {{ format(value) }}<span v-if="note" class="text-muted"> · {{ note }}</span>
                        </td>
                    </tr>
                </tbody>
            </table>
        </details>
    </figure>
</template>
