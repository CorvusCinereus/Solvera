<!--
SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
SPDX-License-Identifier: GPL-3.0-only
-->

<script setup lang="ts">
import { Ref, ref } from 'vue';

//const props = defineProps({session: String});

const messages: Ref<{role: string, content: string}[]> = ref([]);
const user_input = ref('');

async function on_input() {
  messages.value.push({role: 'user', content: user_input.value});
  messages.value.push({role: 'assistant', content: user_input.value});
  user_input.value = '';

  // TODO: 调用大模型回答
}
</script>

<template>
  <div class="chatpage">
    <div class="col">
      <div class="message panel">
        <ul class="messages">
          <li v-for="(item, index) in messages" :key="index">
            <span class="message" :class="item.role">{{ item.content }}</span>
          </li>
        </ul>
      </div>
      <div class="input panel">
        <div class="row">
          <input type="text" placeholder="聊点什么..." v-model="user_input">
          <img src="/send.svg" @pointerdown="(e) => {e.preventDefault()}" @click="on_input">
        </div>
      </div>
    </div>
  </div>
</template>
