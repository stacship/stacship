<script setup lang="ts">
import type { SelectContentEmits, SelectContentProps } from 'reka-ui';
import type { HTMLAttributes } from 'vue';
import { reactiveOmit } from '@vueuse/core';
import { cn } from 'cn';
import { SelectContent, SelectPortal, SelectViewport, useForwardPropsEmits } from 'reka-ui';
import { SelectScrollDownButton, SelectScrollUpButton } from '.';

defineOptions({
    inheritAttrs: false,
});

const props = withDefaults(defineProps<SelectContentProps & { class?: HTMLAttributes['class'] }>(), {
    position: 'popper',
    sideOffset: 6,
    collisionPadding: 8,
});
const emits = defineEmits<SelectContentEmits>();

const delegatedProps = reactiveOmit(props, 'class');

const forwarded = useForwardPropsEmits(delegatedProps, emits);
</script>

<template>
    <SelectPortal>
        <SelectContent
            data-slot="select-content"
            v-bind="{ ...$attrs, ...forwarded }"
            :class="
                cn(
                    'data-[state=open]:animate-pop-in data-[state=closed]:animate-pop-out border-line shadow-float text-ink z-50 max-h-[min(20rem,var(--reka-select-content-available-height))] max-w-[calc(100vw-1rem)] min-w-(--reka-select-trigger-width) overflow-hidden rounded-xl border bg-raised data-[side=top]:[--pop-from:0.5rem]',
                    props.class,
                )
            "
        >
            <SelectScrollUpButton />
            <SelectViewport class="p-1.5">
                <slot />
            </SelectViewport>
            <SelectScrollDownButton />
        </SelectContent>
    </SelectPortal>
</template>
