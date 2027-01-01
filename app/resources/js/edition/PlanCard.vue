<script setup lang="ts">
import type { TeamPlan, Used } from '@/types';

/** A team's plan. There are none here, and StacShip's own cloud has another version of this file. */
defineProps<{ plan: TeamPlan; projects: Used }>();
</script>

<template><span /></template>
