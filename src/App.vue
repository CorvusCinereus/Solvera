<!--
SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
SPDX-License-Identifier: GPL-3.0-only
-->

<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue';
import ChatPage from './ChatPage.vue';
import SettingPage from './SettingPage.vue';
// import { load } from '@tauri-apps/plugin-store';

const show_setting_page = ref(false);
const show_character_panel = ref(false);
//const is_divider_dragging = ref(false);
//const character_panel_width = ref(280);
//
//function on_divier_dragging(event: PointerEvent) {
//  event.preventDefault();
//}

onMounted(async () => {
  // 阻止浏览器默认行为
  document.addEventListener('contextmenu', (e) => {e.preventDefault()});

  // 加载设置
//  const store = await load('store.json');
//  character_panel_width.value = await store.get('character_panel_with') ?? 280;
});

onUnmounted(async () => {
  // 移除事件监听
  document.removeEventListener('contextmenu', (e) => {e.preventDefault()});

  // 保存设置
//  const store = await load('store.json');
//
//  await store.set('character_panel_with', {value: character_panel_width});
//
//  await store.save();
});
</script>

<template>
  <main
    class="container"
    :class="show_character_panel ? 'character-expanded' : 'character-collapsed'"
  >
    <div class="floating" v-if="show_setting_page">
      <SettingPage @close="() => {show_setting_page = false}"></SettingPage>
    </div>
    <div class="character-drawer" :class="{show: show_character_panel}">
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
              <img class="button icon" src="/setting.svg">
              <label class="setting button label">设置</label>
            </div>
          </div>
        </div>
      </div>
    </div>
    <div class="row">
      <!-- <div class="divider" v-if="show_character_panel" :class="{dragging: is_divider_dragging}" @pointerdown="on_divier_dragging"></div> -->
      <div class="chat panel">
        <div class="col">
          <ChatPage class="chatpage"></ChatPage>
          <div class="input panel">
            <div class="row">
              <input type="text" placeholder="聊点什么...">
              <img src="/send.svg" @pointerdown="(e) => {e.preventDefault()}">
            </div>
          </div>
        </div>
      </div>
    </div>
  </main>
</template>
