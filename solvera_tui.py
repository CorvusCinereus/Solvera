"""Solvera 的零依赖交互式终端界面。

运行 `python solvera.py` 即可打开。菜单使用方向键或 j/k 选择，
Enter 确认，q/Esc 返回；所有实际动作复用 solvera.py 的管理命令。
"""
from __future__ import annotations

import io
import json
import os
import shutil
import sys
import time
import textwrap
from contextlib import contextmanager, redirect_stderr, redirect_stdout
from types import SimpleNamespace

import solvera

RESET = "\033[0m"
BOLD = "\033[1m"
DIM = "\033[2m"
RED = "\033[31m"
CYAN = "\033[36m"
REVERSE = "\033[7m"
COLOR = sys.stdout.isatty() and not os.environ.get("NO_COLOR")


def _style(code, text):
    return f"{code}{text}{RESET}" if COLOR else str(text)


def _width():
    return max(40, min(shutil.get_terminal_size((80, 24)).columns, 110))


def _wrap(text):
    width = max(20, _width() - 4)
    lines = []
    for line in str(text).splitlines() or [""]:
        lines.extend(textwrap.wrap(line, width=width, replace_whitespace=False) or [""])
    return lines


def _exit_message(exc):
    code = getattr(exc, "code", None)
    if isinstance(code, str) and code.strip():
        return code.strip()
    if code not in (None, 0):
        return str(code)
    return "命令失败"


class Terminal:
    """Small ANSI/keyboard layer that works on Linux, macOS and Windows."""

    def __init__(self):
        self.windows = os.name == "nt"
        if self.windows:
            try:
                import ctypes
                kernel32 = ctypes.windll.kernel32
                handle = kernel32.GetStdHandle(-11)
                mode = ctypes.c_uint32()
                if kernel32.GetConsoleMode(handle, ctypes.byref(mode)):
                    kernel32.SetConsoleMode(handle, mode.value | 0x0004)
            except Exception:
                pass

    def write(self, text):
        sys.stdout.write(text)
        sys.stdout.flush()

    def clear(self):
        self.write("\033[2J\033[H\033[?25l")

    def hide_cursor(self):
        self.write("\033[?25l")

    def show_cursor(self):
        self.write("\033[?25h")

    def enter(self):
        self.hide_cursor()

    def leave(self):
        self.write("\033[?25h" + RESET + "\n")

    @contextmanager
    def _raw(self):
        if self.windows:
            yield
            return
        import termios
        import tty
        fd = sys.stdin.fileno()
        old = termios.tcgetattr(fd)
        try:
            tty.setraw(fd)
            yield
        finally:
            termios.tcsetattr(fd, termios.TCSADRAIN, old)

    def read_key(self):
        if self.windows:
            return self._read_windows()
        return self._read_unix()

    @staticmethod
    def _read_windows():
        import msvcrt
        char = msvcrt.getwch()
        if char in ("\x00", "\xe0"):
            code = msvcrt.getwch()
            return {"H": "up", "P": "down", "K": "left", "M": "right",
                    "G": "home", "O": "end"}.get(code, "")
        if char in ("\r", "\n"):
            return "enter"
        if char == "\x1b":
            return "esc"
        if char == "\x03":
            raise KeyboardInterrupt
        if char == "\x08":
            return "backspace"
        return char.lower()

    def _read_unix(self):
        import select
        fd = sys.stdin.fileno()
        with self._raw():
            char = os.read(fd, 1)
            if not char:
                return "eof"
            if char == b"\x03":
                raise KeyboardInterrupt
            if char in (b"\r", b"\n"):
                return "enter"
            if char in (b"\x7f", b"\x08"):
                return "backspace"
            if char == b"\x1b":
                sequence = char
                while len(sequence) < 16:
                    ready, _, _ = select.select([fd], [], [], 0.03)
                    if not ready:
                        break
                    sequence += os.read(fd, 1)
                    if sequence in (b"\x1b[A", b"\x1b[B", b"\x1b[C", b"\x1b[D",
                                    b"\x1b[H", b"\x1b[F", b"\x1b[5~", b"\x1b[6~",
                                    b"\x1bOA", b"\x1bOB", b"\x1bOC", b"\x1bOD"):
                        break
                return {b"\x1b[A": "up", b"\x1b[B": "down", b"\x1b[C": "right",
                        b"\x1b[D": "left", b"\x1b[H": "home", b"\x1b[F": "end",
                        b"\x1b[5~": "pageup", b"\x1b[6~": "pagedown",
                        b"\x1bOA": "up", b"\x1bOB": "down", b"\x1bOC": "right",
                        b"\x1bOD": "left"}.get(sequence, "esc")
            try:
                return char.decode("utf-8").lower()
            except UnicodeDecodeError:
                return ""


class SolveraTUI:
    def __init__(self):
        self.term = Terminal()

    def run(self):
        self.term.enter()
        try:
            self.main_menu()
        except KeyboardInterrupt:
            pass
        finally:
            self.term.leave()
            print("已退出 Solvera 管理控制台。")

    # ---------- rendering ----------

    def status_summary(self):
        try:
            settings = solvera._settings()
        except Exception as exc:
            return f"配置：{_exit_message(exc) if isinstance(exc, SystemExit) else exc}"
        return (f"数据目录 {settings.data_dir}  ·  模型 {settings.provider}  ·  "
                f"图像 {settings.image_provider}  ·  语音 {settings.voice_provider}")

    def draw(self, title, lines, footer="", extra=None):
        self.term.clear()
        self.term.write(_style(BOLD + CYAN, " Solvera Agent Server · 管理控制台") + "\n")
        self.term.write(_style(DIM, "─" * _width()) + "\n")
        for line in _wrap(self.status_summary()):
            self.term.write(line + "\n")
        for line in extra or []:
            for wrapped in _wrap(line):
                self.term.write(wrapped + "\n")
        self.term.write("\n" + _style(BOLD, f" {title}") + "\n\n")
        for line in lines:
            self.term.write(line + "\n")
        if footer:
            self.term.write("\n" + _style(DIM, footer) + "\n")

    def message(self, title, text="", *, ok=True):
        self.term.show_cursor()
        lines = _wrap(text or "完成。")
        if not ok:
            lines = [_style(RED, line) for line in lines]
        self.draw(title, lines, "按任意键返回")
        self.term.read_key()

    def prompt(self, label, default="", *, allow_empty=False):
        self.term.show_cursor()
        while True:
            self.term.write("\n" + _style(BOLD, label))
            if default:
                self.term.write(_style(DIM, f"（默认 {default}）"))
            self.term.write("\n  > ")
            try:
                value = input().strip()
            except (EOFError, KeyboardInterrupt):
                return None
            if not value and default:
                value = str(default)
            if value or allow_empty:
                return value
            self.term.write(_style(RED, "  输入不能为空。") + "\n")

    def select(self, title, items, *, footer="↑/↓ 或 j/k 选择 · Enter 确认 · q/Esc 返回", extra=None):
        if not items:
            return None
        index = 0
        while True:
            lines = []
            for number, item in enumerate(items, start=1):
                marker = "❯" if number - 1 == index else " "
                line = f"{marker} {number:>2}. {item}"
                if number - 1 == index:
                    line = _style(REVERSE + BOLD, line)
                lines.append(line)
            self.draw(title, lines, footer, extra)
            key = self.term.read_key()
            if key in ("up", "k", "pageup"):
                index = (index - 1) % len(items)
            elif key in ("down", "j", "pagedown"):
                index = (index + 1) % len(items)
            elif key == "home":
                index = 0
            elif key == "end":
                index = len(items) - 1
            elif key == "enter":
                return index
            elif key in ("esc", "q", "backspace", "eof"):
                return None
            elif len(key) == 1 and key in "123456789" and int(key) <= len(items):
                return int(key) - 1

    # ---------- command helpers ----------

    def capture(self, handler, **kwargs):
        out, err = io.StringIO(), io.StringIO()
        try:
            with redirect_stdout(out), redirect_stderr(err):
                handler(SimpleNamespace(**kwargs))
        except SystemExit as exc:
            detail = err.getvalue().strip() or _exit_message(exc)
            return False, detail
        except KeyboardInterrupt:
            return False, "已取消。"
        except Exception as exc:
            return False, f"{type(exc).__name__}: {exc}"
        text = out.getvalue().strip()
        extra = err.getvalue().strip()
        if extra:
            text = (text + "\n" + extra).strip()
        return True, text

    def json_command(self, title, handler, **kwargs):
        ok, text = self.capture(handler, **kwargs)
        if not ok:
            self.message(title, text, ok=False)
            return None
        try:
            return json.loads(text)
        except (TypeError, ValueError):
            self.message(title, f"无法解析命令输出：\n{text}", ok=False)
            return None

    def silent_json(self, handler, **kwargs):
        ok, text = self.capture(handler, **kwargs)
        if not ok:
            return None
        try:
            return json.loads(text)
        except (TypeError, ValueError):
            return None

    def run_and_show(self, title, handler, **kwargs):
        ok, text = self.capture(handler, **kwargs)
        self.message(title, text or "完成。", ok=ok)
        return ok

    # ---------- menus ----------

    def main_menu(self):
        items = ["账号管理", "角色管理", "图像生成", "语音生成", "模型下载/预热",
                 "启动服务器", "查看当前配置", "退出"]
        handlers = [self.account_menu, self.persona_menu, self.image_menu,
                    self.voice_menu, self.model_menu, self.server_menu, self.show_config]
        while True:
            index = self.select("主菜单", items, footer="↑/↓ 选择 · Enter 确认 · q 退出")
            if index is None or items[index] == "退出":
                return
            try:
                handlers[index]()
            except KeyboardInterrupt:
                continue

    def account_menu(self):
        items = ["创建账号", "查看账号列表", "返回"]
        while True:
            index = self.select("账号管理", items)
            if index is None or index == 2:
                return
            if index == 0:
                self.create_account()
            else:
                self.list_accounts()

    def create_account(self):
        self.draw("创建账号", [_style(DIM, "创建后终端会显示一次 token，请私下保存。")], "Ctrl+C 取消")
        name = self.prompt("用户名（1–100 字符）")
        if not name:
            return
        self.run_and_show("账号创建结果", solvera.command_create_user, name=name)

    def _users(self):
        data = self.silent_json(solvera.command_list_users)
        return data if isinstance(data, list) else None

    def list_accounts(self):
        users = self._users()
        if users is None:
            self.message("账号列表", "无法读取账号，请检查配置或数据库。", ok=False)
            return
        if not users:
            self.message("账号列表", "暂无账号，请先创建账号。")
            return
        lines = []
        for user in users:
            created = time.strftime("%Y-%m-%d %H:%M", time.localtime(user.get("created", 0)))
            lines.append(f"{user['name']}\n  ID: {user['id']}\n  创建: {created}")
        self.message("账号列表", "\n".join(lines))

    def pick_account(self, title):
        users = self._users()
        if users is None:
            self.message(title, "无法读取账号，请检查配置或数据库。", ok=False)
            return None
        if not users:
            self.message(title, "暂无账号，请先创建账号。", ok=False)
            return None
        items = [f"{user['name']}  ({user['id']})" for user in users]
        index = self.select(title, items)
        return users[index] if index is not None else None

    def persona_menu(self):
        items = ["创建角色", "查看角色列表", "返回"]
        while True:
            index = self.select("角色管理", items)
            if index is None or index == 2:
                return
            if index == 0:
                self.create_persona()
            else:
                self.list_personas()

    def create_persona(self):
        account = self.pick_account("选择要添加角色的账号")
        if not account:
            return
        self.draw("创建角色", [_style(DIM, f"账号：{account['name']}")], "Ctrl+C 取消")
        name = self.prompt("角色名（1–100 字符）")
        if not name:
            return
        mode = self.select("角色设定", ["使用默认设定", "输入自定义设定", "从文件读取"])
        if mode is None:
            return
        core = core_file = None
        if mode == 1:
            core = self.prompt("角色设定（单行，1–8000 字符）")
            if not core:
                return
        elif mode == 2:
            core_file = self.prompt("角色设定文件路径（UTF-8）")
            if not core_file:
                return
        self.run_and_show("角色创建结果", solvera.command_create_persona,
                          user=account["name"], name=name, core=core, core_file=core_file)

    def list_personas(self):
        account = self.pick_account("选择要查看的账号")
        if not account:
            return
        data = self.json_command("角色列表", solvera.command_list_personas, user=account["name"])
        if not isinstance(data, dict):
            return
        personas = data.get("personas", [])
        if not personas:
            self.message("角色列表", "该账号暂无角色。")
            return
        lines = [f"账号：{data['user']['name']}\n"]
        lines.extend(f"{p['name']}  revision={p['revision']}\n  ID: {p['id']}" for p in personas)
        self.message("角色列表", "\n".join(lines))

    def _image_status(self):
        data = self.silent_json(solvera.command_image, action="status")
        if not isinstance(data, dict):
            return None
        return (f"当前图像：{data.get('image_provider')} / {data.get('image_device')} / "
                f"{data.get('image_dtype')} · 超时 {data.get('image_timeout_seconds')} 秒")

    def image_menu(self):
        items = ["开启真实 FLUX（使用当前设备/精度）", "开启真实 FLUX（CPU + bf16）",
                 "开启真实 FLUX（CUDA + bf16）", "开启模拟图像（MOCK）", "关闭图像生成",
                 "查看详细状态", "返回"]
        while True:
            status = self._image_status()
            index = self.select("图像生成", items, extra=[status] if status else [])
            if index is None or index == 6:
                return
            if index == 0:
                self.run_and_show("图像生成", solvera.command_image, action="on",
                                  provider="flux", device=None, dtype=None)
            elif index == 1:
                self.run_and_show("图像生成", solvera.command_image, action="on",
                                  provider="flux", device="cpu", dtype="bf16")
            elif index == 2:
                self.run_and_show("图像生成", solvera.command_image, action="on",
                                  provider="flux", device="cuda", dtype="bf16")
            elif index == 3:
                self.run_and_show("图像生成", solvera.command_image, action="on",
                                  provider="mock", device=None, dtype=None)
            elif index == 4:
                self.run_and_show("图像生成", solvera.command_image, action="off",
                                  provider=None, device=None, dtype=None)
            else:
                data = self.json_command("图像详细状态", solvera.command_image, action="status")
                if isinstance(data, dict):
                    self.message("图像详细状态", "\n".join(f"{key}: {value}" for key, value in data.items()))

    def _voice_status(self):
        data = self.silent_json(solvera.command_voice, action="status")
        if not isinstance(data, dict):
            return None
        return (f"当前语音：{data.get('voice_provider')} · ASR {data.get('voice_asr_device')} · "
                f"TTS {data.get('voice_tts_device')} · 参考声音 {data.get('voice_reference_enabled')}")

    def voice_menu(self):
        items = ["开启真实本地语音（使用当前设备）", "开启真实本地语音（CPU）",
                 "开启真实本地语音（CUDA）", "开启模拟语音（MOCK）", "关闭语音功能",
                 "启用授权参考声音", "关闭授权参考声音", "查看详细状态", "返回"]
        while True:
            status = self._voice_status()
            index = self.select("语音生成", items, extra=[status] if status else [])
            if index is None or index == 8:
                return
            if index == 0:
                self.run_and_show("语音生成", solvera.command_voice, action="on", provider="local",
                                  asr_device=None, tts_device=None, reference=False)
            elif index == 1:
                self.run_and_show("语音生成", solvera.command_voice, action="on", provider="local",
                                  asr_device="cpu", tts_device="cpu", reference=False)
            elif index == 2:
                self.run_and_show("语音生成", solvera.command_voice, action="on", provider="local",
                                  asr_device="cuda", tts_device="cuda", reference=False)
            elif index == 3:
                self.run_and_show("语音生成", solvera.command_voice, action="on", provider="mock",
                                  asr_device=None, tts_device=None, reference=False)
            elif index == 4:
                self.run_and_show("语音生成", solvera.command_voice, action="off", provider=None,
                                  asr_device=None, tts_device=None, reference=False)
            elif index == 5:
                self.run_and_show("授权参考声音", solvera.command_voice_reference,
                                  action="reference", reference_action="on")
            elif index == 6:
                self.run_and_show("授权参考声音", solvera.command_voice_reference,
                                  action="reference", reference_action="off")
            else:
                data = self.json_command("语音详细状态", solvera.command_voice, action="status")
                if isinstance(data, dict):
                    self.message("语音详细状态", "\n".join(f"{key}: {value}" for key, value in data.items()))

    def model_menu(self):
        items = ["BGE 记忆门控：下载/预热", "FLUX 图像：仅下载权重（不加载）",
                 "FLUX 图像：下载并加载检查", "FLUX 图像：仅检查本地模型",
                 "语音：下载 ASR 权重", "语音：下载 TTS 权重", "语音：下载全部权重",
                 "语音：下载并检查全部模型", "语音：仅检查 ASR 模型", "语音：仅检查 TTS 模型",
                 "语音：仅检查全部模型", "返回"]
        while True:
            index = self.select(
                "模型下载/预热", items,
                extra=["下载会占用网络、磁盘和较长时间；可用 HF_TOKEN / HF_ENDPOINT 环境变量控制访问。"],
            )
            if index is None or index == 11:
                return
            if index == 0:
                self.run_warmup("BGE 记忆门控", solvera.warm_memory_gate)
            elif index == 1:
                self.run_warmup("下载 FLUX 权重", solvera.download_image_model)
            elif index == 2:
                self.run_warmup("下载并检查 FLUX 图像模型", solvera.warm_image_model, download=True)
            elif index == 3:
                self.run_warmup("检查 FLUX 本地模型", solvera.warm_image_model, download=False)
            elif index == 4:
                self.run_warmup("下载语音 ASR 权重", solvera.download_voice_models, model="asr")
            elif index == 5:
                self.run_warmup("下载语音 TTS 权重", solvera.download_voice_models, model="tts")
            elif index == 6:
                self.run_warmup("下载全部语音权重", solvera.download_voice_models, model="both")
            elif index == 7:
                self.run_warmup("下载并检查全部语音模型", solvera.warm_voice_models,
                                model="both", download=True)
            elif index == 8:
                self.run_warmup("检查语音 ASR 模型", solvera.warm_voice_models, model="asr", download=False)
            elif index == 9:
                self.run_warmup("检查语音 TTS 模型", solvera.warm_voice_models, model="tts", download=False)
            else:
                self.run_warmup("检查全部语音模型", solvera.warm_voice_models, model="both", download=False)

    def run_warmup(self, title, handler, **kwargs):
        self.term.show_cursor()
        self.term.clear()
        self.term.write(_style(BOLD, f" {title}") + "\n\n")
        self.term.write("这可能需要数分钟；下载/加载日志会显示在下方，Ctrl+C 可取消。\n\n")
        try:
            settings = solvera._settings(validate=False)
            result = handler(settings, **kwargs)
        except SystemExit as exc:
            self.message(f"{title}失败", _exit_message(exc), ok=False)
            return
        except KeyboardInterrupt:
            self.message(f"{title}已取消", "操作已取消。", ok=False)
            return
        except Exception as exc:
            self.message(f"{title}失败", f"{type(exc).__name__}: {exc}", ok=False)
            return
        self.message(f"{title}完成", json.dumps(result, ensure_ascii=False, indent=2))

    def _server_preview(self):
        host = os.getenv("SERVER_HOST") or "127.0.0.1"
        port = os.getenv("SERVER_PORT") or "8000"
        return f"当前启动配置：{host}:{port}（启动时以 .env 和管理界面选择为准）"

    def server_menu(self):
        items = ["按 .env 配置启动", "监听本机 127.0.0.1:8000", "监听所有网卡 0.0.0.0:8000",
                 "自定义主机和端口", "启动前创建账号", "返回"]
        while True:
            index = self.select("启动服务器", items, extra=[self._server_preview()])
            if index is None or index == 5:
                return
            if index == 0:
                self.start_server(None, None, None)
            elif index == 1:
                self.start_server("127.0.0.1", 8000, None)
            elif index == 2:
                self.start_server("0.0.0.0", 8000, None)
            elif index == 3:
                host = self.prompt("监听地址", default=os.getenv("SERVER_HOST") or "127.0.0.1")
                if not host:
                    return
                raw_port = self.prompt("监听端口", default=os.getenv("SERVER_PORT") or "8000")
                if not raw_port:
                    return
                try:
                    port = int(raw_port)
                except ValueError:
                    self.message("启动服务器", "端口必须是整数。", ok=False)
                    continue
                self.start_server(host, port, None)
            else:
                name = self.prompt("启动前创建的账号名")
                if not name:
                    return
                self.start_server(None, None, name)

    def start_server(self, host, port, create_user):
        self.term.show_cursor()
        self.term.clear()
        self.term.write(_style(BOLD, "正在启动 Solvera Agent 服务……") + "\n\n")
        try:
            solvera.command_serve(SimpleNamespace(host=host, port=port, create_user=create_user))
        except SystemExit as exc:
            self.message("启动失败", _exit_message(exc), ok=False)
            return
        except KeyboardInterrupt:
            pass
        except Exception as exc:
            self.message("启动失败", f"{type(exc).__name__}: {exc}", ok=False)
            return
        self.term.show_cursor()
        self.term.write("\n服务已停止。按任意键返回管理菜单……\n")
        self.term.read_key()

    def show_config(self):
        data = self.json_command("当前配置", solvera.command_check)
        if isinstance(data, dict):
            self.message("当前配置", "\n".join(f"{key}: {value}" for key, value in data.items()))


def run():
    if not (sys.stdin.isatty() and sys.stdout.isatty()):
        raise SystemExit("TUI 需要可交互的终端；请使用 solvera.py --help 查看命令行用法。")
    SolveraTUI().run()
