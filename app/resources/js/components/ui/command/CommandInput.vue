<script setup lang="ts">
import type { ListboxFilterProps } from 'reka-ui';
import type { HTMLAttributes } from 'vue';
import { Search } from '@lucide/vue';
import { reactiveOmit } from '@vueuse/core';
import { cn } from 'cn';
import { ListboxFilter, useForwardProps } from 'reka-ui';
import { useCommand } from '.';

defineOptions({
    inheritAttrs: false,
});

const props = defineProps<
    ListboxFilterProps & {
        class?: HTMLAttributes['class'];
    }
>();

const delegatedProps = reactiveOmit(props, 'class');

const forwardedProps = useForwardProps(delegatedProps);

const { filterState } = useCommand();
</script>

<template>
    <div data-slot="command-input-wrapper" class="border-line flex h-13 shrink-0 items-center gap-3 border-b px-4.5">
        <Search class="text-muted size-4 shrink-0" />
        <ListboxFilter
            v-bind="{ ...forwardedProps, ...$attrs }"
            v-model="filterState.search"
            data-slot="command-input"
            auto-focus
            :class="cn('placeholder:text-muted h-full w-full bg-transparent outline-none', props.class)"
        />
    </div>
</template>
