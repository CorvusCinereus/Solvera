<!--
SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
SPDX-License-Identifier: GPL-3.0-only
-->

<script setup lang="ts">
import { ref } from 'vue';
import { appConfig } from './config';
import { load } from '@tauri-apps/plugin-store';

// tab: 页面编号
// 0: 角色设置
// 1: 模型设置
// -1: 附加功能设置
const tab = ref(0);

const emit = defineEmits(['close']);

const context_len = ref(appConfig.model.context_len);
const allow_voice = ref(appConfig.addition.allow_voice);

// 保存配置
async function save() {
  const store = await load('store.json');

  appConfig.model.context_len = context_len.value;
  appConfig.addition.allow_voice = allow_voice.value;
  await store.set('appConfig', appConfig);

  await store.save();

  emit('close');
}
</script>

<template>
  <main class="float panel">
    <div class="col">
      <div class="appbar">
        <label>设置</label>
      </div>
      <div class="row">
        <div class="col">
          <button :class="{active: tab === 0}" @click="() => {tab = 0}">角色设置</button>
          <button :class="{active: tab === 1}" @click="() => {tab = 1}">模型设置</button>
          <button :class="{active: tab === -1}" @click="() => {tab = -1}">附加功能</button>
        </div>
        <div class="col">
          <div class="model setting" v-if="tab === 1">
            <div class="row">
              <span class="setting span" @pointerdown="(e) => {e.preventDefault()}">上下文限制</span>
              <input type="number" v-model="context_len">
            </div>
          </div>
          <div class="addition" v-if="tab === -1">
            <div class="row">
              <span class="setting span" @pointerdown="(e) => {e.preventDefault()}">启用语音合成</span>
              <input type="checkbox" v-model="allow_voice" class="setting checkbox">
            </div>
          </div>
          <div class="setting bottom row">
            <button class="setting save" @click="save">保存</button>
            <button class="setting cancel" @click="() => {emit('close')}">取消</button>
          </div>
        </div>
      </div>
    </div>
  </main>
</template>
