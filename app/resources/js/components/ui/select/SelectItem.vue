<script setup lang="ts">
import type { SelectItemProps } from 'reka-ui';
import type { HTMLAttributes } from 'vue';
import { Check } from '@lucide/vue';
import { reactiveOmit } from '@vueuse/core';
import { cn } from 'cn';
import { SelectItem, SelectItemIndicator, SelectItemText, useForwardProps } from 'reka-ui';

const props = defineProps<SelectItemProps & { class?: HTMLAttributes['class'] }>();

const delegatedProps = reactiveOmit(props, 'class');

const forwardedProps = useForwardProps(delegatedProps);
</script>

<template>
    <SelectItem
        data-slot="select-item"
        v-bind="forwardedProps"
        :class="
            cn(
                'data-[highlighted]:bg-surface flex min-h-9 cursor-pointer items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-sm outline-none select-none data-[disabled]:pointer-events-none data-[disabled]:opacity-50',
                props.class,
            )
        "
    >
        <span class="min-w-0 truncate"
            ><SelectItemText><slot /></SelectItemText
        ></span>
        <SelectItemIndicator class="ml-auto shrink-0">
            <Check class="text-muted size-4" stroke-width="1.75" aria-hidden="true" />
        </SelectItemIndicator>
    </SelectItem>
</template>
