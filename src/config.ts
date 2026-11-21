// 全局共享设置
export interface Config {
  character: {},
  model: {
    context_len: number
  },
  addition: {
    allow_voice: boolean
  }
};

// 初始配置
export const appConfig: Config = {
  character: {},
  model: {
    context_len: 10240,
  },
  addition: {
    allow_voice: false
  }
}
