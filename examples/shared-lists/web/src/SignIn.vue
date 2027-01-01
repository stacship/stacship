<script setup lang="ts">
import { computed, ref } from "vue";
import { app, attempt } from "./backend";

// Signing up and a new password both go by a code that comes by email.
const step = ref<"sign-in" | "sign-up" | "forgot" | "sign-up-code" | "forgot-code">("sign-in");
const [email, password, code, busy] = [ref(""), ref(""), ref(""), ref(false)];
const words = computed(
    () =>
        ({
            "sign-in": { title: "Sign in", button: "Sign in" },
            "sign-up": { title: "Create an account", button: "Send me a code" },
            forgot: { title: "Forgot your password?", button: "Send me a code" },
            "sign-up-code": { title: "Check your email", button: "Create account" },
            "forgot-code": { title: "Check your email", button: "Save and sign in" },
        })[step.value],
);
const hasCode = computed(() => step.value.endsWith("-code"));

async function submit() {
    busy.value = true;
    const [who, secret] = [{ email: email.value }, { password: password.value }];
    await attempt(async () => {
        if (step.value === "sign-in") await app.auth.signIn({ ...who, ...secret });
        else if (step.value === "sign-up-code") await app.auth.verify({ ...who, ...secret, code: code.value.trim() });
        else if (step.value === "forgot-code") await app.auth.resetPassword({ ...who, ...secret, code: code.value.trim() });
        else {
            await (step.value === "sign-up" ? app.auth.signUp(who) : app.auth.forgotPassword(who));
            step.value = `${step.value}-code`;
            password.value = "";
        }
    });
    busy.value = false;
}
</script>

<template>
    <main class="sign-in">
        <p class="brand"><span class="tile" aria-hidden="true">✓</span> Shared lists</p>
        <h1>{{ words.title }}</h1>
        <p v-if="hasCode" class="muted">If {{ email }} is right, a code with 6 digits is there now.</p>
        <form @submit.prevent="submit">
            <label v-if="!hasCode">Email <input v-model="email" type="email" autocomplete="email" required /></label>
            <label v-if="hasCode">
                Code <input v-model="code" inputmode="numeric" autocomplete="one-time-code" pattern="\s*[0-9]{6}\s*" required />
            </label>
            <label v-if="hasCode || step === 'sign-in'">
                {{ hasCode ? "New password" : "Password" }}
                <input v-model="password" type="password" :autocomplete="hasCode ? 'new-password' : 'current-password'" minlength="8" required />
            </label>
            <button class="primary" :disabled="busy">{{ words.button }}</button>
        </form>
        <p class="ways">
            <button v-if="step !== 'sign-in'" type="button" class="quiet" @click="step = 'sign-in'">Sign in instead</button>
            <template v-else>
                <button type="button" class="quiet" @click="step = 'sign-up'">Create an account</button>
                <button type="button" class="quiet" @click="step = 'forgot'">Forgot your password?</button>
            </template>
        </p>
    </main>
</template>
