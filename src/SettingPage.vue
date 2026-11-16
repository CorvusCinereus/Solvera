<!--
SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
SPDX-License-Identifier: GPL-3.0-only
-->

<script setup lang="ts">
import { ref } from 'vue';

// tab: 页面编号
// 0: 角色设置
const tab = ref(0);

const emit = defineEmits(['close']);

// TODO: 页面切换逻辑和具体设置
</script>

<template>
  <main class="float panel">
    <div class="col">
      <div class="appbar">
        <label>设置</label>
        <img src="/close.svg" @pointerdown="(e) => {e.preventDefault()}" @click="() => {emit('close')}">
      </div>
      <div class="row">
        <div class="col">
          <button :class="{active: tab === 0}">角色设置</button>
        </div>
        <div class="col">
          <!--TODO: 设置页面-->
        </div>
      </div>
    </div>
  </main>
</template>
