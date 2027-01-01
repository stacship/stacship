<script setup lang="ts">
import { problem, user } from "./backend";
import Lists from "./Lists.vue";
import SignIn from "./SignIn.vue";
</script>

<template>
    <Lists v-if="user" :key="user.id" :user="user" />
    <SignIn v-else-if="user === null" />
    <p v-if="problem" class="problem" role="alert">
        {{ problem }}
        <button type="button" class="quiet" @click="problem = ''">Close</button>
    </p>
</template>
