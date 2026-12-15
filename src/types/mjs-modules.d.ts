// T1：scripts/*.mjs 工具脚本没有手写 .d.ts，测试直接 import 时按 any 处理（仅类型声明，不影响运行）。
declare module "*.mjs";
