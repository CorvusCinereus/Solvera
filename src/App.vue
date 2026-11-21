<!--
SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
SPDX-License-Identifier: GPL-3.0-only
-->

<script setup lang="ts">
import { onMounted, onUnmounted, ref, watch } from 'vue';
import ChatPage from './ChatPage.vue';
import SettingPage from './SettingPage.vue';
import { load } from '@tauri-apps/plugin-store';
import { appConfig, Config } from './config';

const show_setting_page = ref(false);
const show_character_panel = ref(false);

// -----------------------实现拖动修改character panel宽度----------------------------
const MIN_CHARACTER_PANEL_WIDTH = 220;
const MIN_CHAT_PANEL_WIDTH = 280;
const MIN_PANEL_MARGIN = 48;
const DEFAULT_CHARACTER_PANEL_WIDTH = 280;

const is_divider_dragging = ref(false);
const character_panel_width = ref(DEFAULT_CHARACTER_PANEL_WIDTH);
let character_panel_left = 16;

watch(character_panel_width, async (newValue) => {
  const store = await load('store.json');
  await store.set('character_panel_width', newValue);
  await store.save();
});

function on_divider_pointerdown(event: PointerEvent) {
  event.preventDefault();
  is_divider_dragging.value = true;
  character_panel_left = (event.currentTarget as HTMLElement).parentElement?.getBoundingClientRect().left ?? 16;
  (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
}

function on_divider_pointermove(event: PointerEvent) {
  if (!is_divider_dragging.value) {
    return;
  }

  const max_width = Math.max(
    MIN_CHARACTER_PANEL_WIDTH,
    window.innerWidth - MIN_PANEL_MARGIN - MIN_CHAT_PANEL_WIDTH,
  );

  character_panel_width.value = Math.min(
    Math.max(event.clientX - character_panel_left, MIN_CHARACTER_PANEL_WIDTH),
    max_width,
  );
}

function on_divider_pointerup(event: PointerEvent) {
  if (!is_divider_dragging.value) {
    return;
  }

  is_divider_dragging.value = false;
  const target = event.currentTarget as HTMLElement;
  if (target.hasPointerCapture(event.pointerId)) {
    target.releasePointerCapture(event.pointerId);
  }
}

// --------------------------------------------------------------------------

onMounted(async () => {
  // 阻止浏览器默认行为
  document.addEventListener('contextmenu', (e) => {e.preventDefault()});

  // 加载设置
  const store = await load('store.json');
  character_panel_width.value = await store.get('character_panel_width') ?? 280;

  const config = await store.get<Config>('appConfig');
  if (config) {
    appConfig.model = config.model;
    appConfig.character = config.character;
    appConfig.addition = config.addition;
  }
});

onUnmounted(async () => {
  // 移除事件监听
  document.removeEventListener('contextmenu', (e) => {e.preventDefault()});
});
</script>

<template>
  <main
    class="container"
    :class="[
      show_character_panel ? 'character-expanded' : 'character-collapsed',
      { resizing: is_divider_dragging },
    ]"
    :style="{ '--character-width': `${character_panel_width}px` }"
  >
    <div class="floating" v-if="show_setting_page">
      <SettingPage @close="() => {show_setting_page = false}"></SettingPage>
    </div>
    <div class="character-drawer" :class="{show: show_character_panel, resizing: is_divider_dragging}">
      <div class="character panel">
        <div class="col">
          <button
            class="character-toggle"
            @click="show_character_panel = !show_character_panel"
            @pointerdown="(e) => {e.preventDefault()}"
          >
            <img class="character-image" src="/test_character.svg"> <!--TODO: character gif-->
          </button>
          <div class="character-actions">
            <button>互动</button>
            <!--TODO: 状态显示-->
            <div class="setting button" @click="() => show_setting_page = true">
              <img class="button icon" src="/setting.svg" @pointerdown="(e) => {e.preventDefault()}">
              <label class="setting button label">设置</label>
            </div>
          </div>
        </div>
      </div>
      <div
        v-if="show_character_panel"
        class="character-divider"
        :class="{dragging: is_divider_dragging}"
        @pointerdown="on_divider_pointerdown"
        @pointermove="on_divider_pointermove"
        @pointerup="on_divider_pointerup"
        @pointercancel="on_divider_pointerup"
      ></div>
    </div>
    <div class="row">
      <div class="chat panel">
        <div class="col">
          <ChatPage class="chatpage"></ChatPage>
        </div>
      </div>
    </div>
  </main>
</template>
