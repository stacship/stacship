<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';
import { ref } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppInput from '@/components/AppInput.vue';

const props = defineProps<{
    title: string;
    action: string;
    url: string;
    typeToConfirm?: string;
    askPassword?: boolean;
}>();

const open = ref(false);
const typed = ref('');
const form = useForm({ current_password: '' });

function show() {
    typed.value = '';
    form.reset();
    form.clearErrors();
    open.value = true;
}

function submit() {
    form.transform((data) => (props.askPassword ? data : {})).delete(props.url, {
        preserveScroll: true,
        onSuccess: () => (open.value = false),
        onError: () => form.reset(),
    });
}
</script>

<template>
    <slot name="trigger" :show="show">
        <AppButton variant="danger" @click="show">{{ action }}</AppButton>
    </slot>
    <AppDialog v-model:open="open" :title="title">
        <form class="grid gap-5" @submit.prevent="submit">
            <div class="text-muted text-sm leading-relaxed"><slot /></div>
            <AppInput
                v-if="typeToConfirm"
                v-model="typed"
                :label="`Type “${typeToConfirm}” to confirm`"
                autocomplete="off"
                autofocus
            />
            <AppInput
                v-if="askPassword"
                v-model="form.current_password"
                label="Your password"
                type="password"
                autocomplete="current-password"
                required
                :autofocus="!typeToConfirm"
                :error="form.errors.current_password"
            />
            <template v-for="(message, field) in form.errors" :key="field">
                <p v-if="field !== 'current_password'" role="alert" class="text-danger text-sm">{{ message }}</p>
            </template>
            <div class="flex justify-end gap-2">
                <AppButton variant="secondary" @click="open = false">Cancel</AppButton>
                <AppButton
                    type="submit"
                    variant="danger"
                    :disabled="form.processing || (typeToConfirm !== undefined && typed !== typeToConfirm)"
                >
                    {{ action }}
                </AppButton>
            </div>
        </form>
    </AppDialog>
</template>
