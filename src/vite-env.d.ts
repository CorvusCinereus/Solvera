/**
* SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
* SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
* SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
* SPDX-License-Identifier: GPL-3.0-only
*/

declare module "*.css";

declare module "*.vue" {
  import type { DefineComponent } from "vue";
  const component: DefineComponent<{}, {}, any>;
  export default component;
}
