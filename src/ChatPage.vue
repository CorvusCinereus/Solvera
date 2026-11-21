<script setup lang="ts">
import { Channel, invoke } from '@tauri-apps/api/core';
import { Ref, ref } from 'vue';

const messages: Ref<{role: string, content: string}[]> = ref([]);
const user_input = ref('');
const isStreaming = ref(false);

async function on_input() {
  const text = user_input.value.trim();
  if (!text || isStreaming.value) return;

  isStreaming.value = true;
  user_input.value = '';

  messages.value.push({ role: 'user', content: text });
  messages.value.push({ role: 'assistant', content: '' });

  const assistant = messages.value[messages.value.length - 1];

  const channel = new Channel<string>();
  channel.onmessage = (token) => {
    assistant.content += token;
  };

  try {
    await invoke('chat', {
      channel,
      message: text,
    });
  } catch (err) {
    assistant.content += `\n[请求失败: ${String(err)}]`;
  } finally {
    isStreaming.value = false;
  }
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
          <input
            type="text"
            placeholder="聊点什么..."
            v-model="user_input"
            :disabled="isStreaming"
            @keyup.enter="on_input"
            >
          <img
            src="/send.svg"
            @pointerdown="(e) => e.preventDefault()"
            @click="on_input"
            >
        </div>
      </div>
    </div>
  </div>
</template>
