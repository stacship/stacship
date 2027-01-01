<script setup lang="ts">
import type { SelectTriggerProps } from 'reka-ui';
import type { HTMLAttributes } from 'vue';
import { ChevronsUpDown } from '@lucide/vue';
import { reactiveOmit } from '@vueuse/core';
import { cn } from 'cn';
import { SelectIcon, SelectTrigger, useForwardProps } from 'reka-ui';

const props = defineProps<SelectTriggerProps & { class?: HTMLAttributes['class'] }>();

const delegatedProps = reactiveOmit(props, 'class');
const forwardedProps = useForwardProps(delegatedProps);
</script>

<template>
    <SelectTrigger
        data-slot="select-trigger"
        v-bind="forwardedProps"
        :class="
            cn(
                'border-line hover:border-muted/50 data-[state=open]:border-muted/50 aria-invalid:border-danger flex h-10 w-full cursor-pointer items-center justify-between gap-2 rounded-[10px] border bg-raised px-3 text-left text-sm transition-colors disabled:cursor-not-allowed disabled:opacity-50',
                props.class,
            )
        "
    >
        <slot />
        <SelectIcon as-child>
            <ChevronsUpDown class="text-muted size-4 shrink-0" stroke-width="1.75" aria-hidden="true" />
        </SelectIcon>
    </SelectTrigger>
</template>
