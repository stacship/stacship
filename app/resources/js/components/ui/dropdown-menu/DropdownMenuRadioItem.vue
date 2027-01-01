<script setup lang="ts">
import { Check } from '@lucide/vue';
import type { DropdownMenuRadioItemEmits, DropdownMenuRadioItemProps } from 'reka-ui';
import { DropdownMenuItemIndicator, DropdownMenuRadioItem, useForwardPropsEmits } from 'reka-ui';

const props = defineProps<DropdownMenuRadioItemProps>();
const emits = defineEmits<DropdownMenuRadioItemEmits>();

const forwarded = useForwardPropsEmits(props, emits);
</script>

<template>
    <DropdownMenuRadioItem
        data-slot="dropdown-menu-radio-item"
        v-bind="forwarded"
        class="data-[highlighted]:bg-surface [&_svg]:text-muted flex min-h-9 cursor-pointer items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-sm outline-none select-none [&_svg]:size-4 [&_svg]:shrink-0"
    >
        <slot />
        <DropdownMenuItemIndicator class="ml-auto">
            <Check stroke-width="1.75" aria-hidden="true" />
        </DropdownMenuItemIndicator>
    </DropdownMenuRadioItem>
</template>
