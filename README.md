<div align="center">
  <img src="docs/images/icon.png" width="96" alt="Wallhaven Daily icon" />
  <h1>Wallhaven Daily</h1>
  <p>每天一张 4K 壁纸，或者按下快捷键自己挑。</p>
  <p>
    <code>Windows</code> &nbsp;
    <code>Rust</code> &nbsp;
    <code>GPUI</code> &nbsp;
    <code>WinHTTP</code>
  </p>
</div>

---

Wallhaven Daily 是一个给 Windows 用的轻量壁纸工具。它平时安静待在系统托盘里，到点帮你换好当天的壁纸；当你想自己挑的时候，按一下 <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>W</kbd>，就会浮出一块只看大图的画廊，方向键翻图，回车落子。

## 为什么用它

- **15 MB 驻留，不占资源**：日常后台只是一个纯 Win32 消息循环，不占 CPU、不开网页内核。预览窗口和图库窗口用完即关，内存随即释放。
- **预览归预览，桌面归桌面**：翻看大图时不会反复刷你的桌面壁纸，只有按下回车或点右上角对勾才真正换上，不喜欢就按 Esc 退出来。
- **每天自动换，关机也不漏**：默认每天 `00:05` 更新。哪怕你 0 点前关机，第二天开机登录后它也会自动把今天那张补上。
- **分类不糊弄**：动漫走 Wallhaven 纯动漫分类（`010`），极简走综合分类（`100`）配 `minimalism` 筛选，均为 SFW、4K 起步、16:9。

## 大图预览

按 <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>W</kbd> 打开大图预览浮层：

![大图预览](docs/images/preview.png)

| 操作 | 效果 |
|---|---|
| <kbd>←</kbd> <kbd>→</kbd> 或 <kbd>A</kbd> <kbd>D</kbd> | 翻看上一张 / 下一张（桌面不变） |
| 鼠标滚轮 | 翻看壁纸 |
| 点击底部缩略图 | 跳到对应的大图预览 |
| <kbd>Tab</kbd> 或左上角小图标 | 切换来源：全部 / 极简 / 动漫 |
| <kbd>Enter</kbd> 或右上角 ✓ | 把当前这张设为桌面壁纸并关闭 |
| <kbd>Delete</kbd> 或垃圾桶图标 | 不喜欢就删掉这张缓存，换下一张 |
| <kbd>Esc</kbd> 或右上角 ✕ | 关闭预览，保持原壁纸不动 |

右上角还有一个刷新图标，点一下就会在后台从 Wallhaven 下载新图补进本地缓存池，新图会自动出现在列表里。

## 控制台

打开方式：右键托盘图标选「控制台」，运行 `wallhaven-daily.exe console`，或双击桌面「壁纸控制台」快捷方式。

![控制台](docs/images/console-overview.png)

控制台有三个标签页：

- **概览**：查看今天是否已更新、本地缓存数量、开机自启开关，以及立即更新、随机换一张、补充图库等常用操作。
- **图库**：以缩略图浏览本地缓存池，喜欢就直接「应用」，不喜欢就点删除。支持鼠标滚轮翻页、拖动右侧细滚动条、点击轨道翻页。
- **记录**：按日期查看历史壁纸记录，一键重新应用过去的某一张。

## 桌面快捷方式与托盘

| 入口 | 行为 |
|---|---|
| 桌面「壁纸预览」或快捷键 <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>W</kbd> | 打开大图预览浮层 |
| 桌面「换壁纸」或托盘菜单「随机换一张」 | 不等确认，立即随机换一张本地壁纸 |
| 桌面「壁纸控制台」或托盘菜单「控制台」 | 打开管理窗口 |
| 托盘左键单击 | 弹出 / 关闭大图预览 |
| 托盘右键菜单 | 更新今日壁纸、补充缓存池、开关开机自启、打开文件夹、退出 |

## 命令行

不带参数双击运行 `wallhaven-daily.exe` 等同于启动托盘后台。命令行子命令如下：

```bash
# 后台与界面
wallhaven-daily.exe tray               # 启动托盘守护进程（含全局快捷键与每日定时）
wallhaven-daily.exe preview            # 打开大图预览
wallhaven-daily.exe console            # 打开控制台窗口

# 换壁纸与缓存池
wallhaven-daily.exe update             # 拉取并应用今日壁纸（今天已换过则不重复）
wallhaven-daily.exe update --force     # 强制再拉一张新的
wallhaven-daily.exe update --style anime       # 指定动漫风格
wallhaven-daily.exe next               # 立即从本地缓存随机换一张
wallhaven-daily.exe refill --count 20  # 向本地缓存池补充新壁纸

# 状态与自启
wallhaven-daily.exe status             # 以 JSON 输出当前状态
wallhaven-daily.exe autostart on       # 开启开机自启（off 关闭）
```

## 数据与配置

壁纸与缓存默认保存在当前用户图片目录下的 `Pictures\Wallhaven-Daily\`（完整路径即 `%USERPROFILE%\Pictures\Wallhaven-Daily`）：

- 根目录下的 `wallhaven-*` 图片、`history.json`、`state.json`：下载归档的图片、壁纸历史记录与当前桌面壁纸状态。
- `cache/`：供大图预览快速翻阅的本地候选池。`cache/thumbs/` 存放胶片条的小缩略图，避免把大量原图同时读进内存。
- 配置文件位于 `%APPDATA%\wallhaven-daily\config.json`，可修改每日更新时间 `daily_time`、缓存池目标数量 `pool_target` 和全局快捷键 `hotkey`。需要把壁纸存到其他位置时，修改 `data_dir` 即可。

程序通过单实例互斥体保证后台只运行一个实例。重复执行 `preview`、`console` 或 `next` 等命令时，会直接调用正在运行的托盘后台响应。

## 从源码构建

需要 Windows 11、MSVC 2022 Build Tools 和 Windows 10/11 SDK。由于上游 `gpui-pre-macros` 使用了 nightly 特性，仓库固定了 `nightly-2026-10-31` 工具链。

```bash
cargo build --release
```

构建产物位于 `target/release/wallhaven-daily.exe`，图标已在编译时通过 `winresource` 嵌入。将它解压到任意固定目录后运行一次 `wallhaven-daily.exe tray` 或 `wallhaven-daily.exe autostart on` 即可长期使用。
