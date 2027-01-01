<script setup lang="ts">
import type { DialogRootEmits, DialogRootProps } from 'reka-ui';
import { useForwardPropsEmits } from 'reka-ui';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import Command from './Command.vue';

const props = withDefaults(
    defineProps<
        DialogRootProps & {
            title?: string;
            description?: string;
        }
    >(),
    {
        title: 'Menu',
        description: 'Search, then choose with the arrow keys and Enter.',
    },
);
const emits = defineEmits<DialogRootEmits>();

const forwarded = useForwardPropsEmits(props, emits);
</script>

<template>
    <Dialog v-slot="slotProps" v-bind="forwarded">
        <DialogContent class="top-[12vh] w-[min(36rem,calc(100vw-2rem))] translate-y-0 overflow-hidden p-0">
            <DialogHeader class="sr-only">
                <DialogTitle>{{ title }}</DialogTitle>
                <DialogDescription>{{ description }}</DialogDescription>
            </DialogHeader>
            <Command>
                <slot v-bind="slotProps" />
            </Command>
        </DialogContent>
    </Dialog>
</template>
