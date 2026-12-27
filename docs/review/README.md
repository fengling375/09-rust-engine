# 审核中心 · 09-rust-engine

这里只放**需要你拍板的事**：待验收的实机截图、对应的设计参考、具体异议和最终结论。无需读日志或翻聊天记录，打开页面逐张看、逐张选即可。

## 打开与操作

1. 打开 [`index.html`](./index.html)（本地双击即可，无需联网或安装依赖）。
2. 当前批次 **Phase 7D · 界面视觉签收** 有三张实机图：Project Hub、Empty 3D 编辑器、Gizmo 与测试方块。每张与原始 Stitch 设计并排；点截图（或“对比查看”）进入大图，可切换 **并排 / 只看实机 / 只看设计**、放大到 300%、按 `Esc` 关闭。
3. 对每张选 **通过** 或 **需修改**；可选的输入框用来写修改意见（哪里不对、希望怎样）。最后在批次底部选 **同意验收** 或 **不同意，退回修改**，也可写整批备注。
4. 选完不用复制粘贴，也不用点保存：在线时每个选择/文字自动写入本机生成的 `review-results.json`。回到对话说 **“继续”**，我会读取结果并接着处理。

**结论联动规则**
- 整批“同意验收”会把尚未表态的单张自动记为通过，并明确提示数量；只要还有单张标为“需修改”，就不能整批同意，页面会指出是第几张。
- 已同意的批次里把某张改成“需修改”，整批结论会自动回到“退回修改”。整批“退回修改”不会清掉单张结论。
- 改整批结论为同意前，先处理列为“需修改”的单张。按钮再次点击同一结论不会重复保存。

## 保存位置与离线兜底

- **在线**：顶部显示“已保存至文件”，本机回环服务把最新完整结果原子写入 `docs/review/review-results.json`；页脚同时显示服务器确认的 `revision` 和时间。
- **离线**（服务未启动/暂时断开）：顶部显示“未连接 · 选择已暂存本机”。此时选择和文字仍保存在当前浏览器；可点“下载结果快照”，得到 `review-results.json`。把下载文件放到 `docs/review/review-results.json` 后说“继续”即可，服务恢复时页面也会自动重连并优先上传较新的本地更改。
- 结果文件已在 `.gitignore` 中，只留在本机，不随仓库提交或推送。多个浏览器/标签页同时编辑不做字段级合并，以最后保存的较新版本为准；请优先用同一个已打开页面。

## 启动保存服务（需要时）

在项目根目录 `D:\Projects\GameProject\09-rust-engine` 运行，保持该终端开启：

```powershell
node scripts/review_hub_server.mjs
```

无需安装任何 npm 包。服务只监听 `127.0.0.1:47321`，使用 Node 内置模块；首次启动若结果文件不存在，会创建初始文件。文件损坏时会拒绝覆盖并报错，先备份再处理。前端在 `file://` 直接打开也可连接。当前环境已由助手启动正式服务并保持运行；重启电脑后需要手动再运行上面的命令。

## 结果格式（约定 v1）

```json
{
  "schemaVersion": 1,
  "revision": 12,
  "updatedAt": "2026-12-27T10:18:34.000Z",
  "batches": {
    "phase-7d-visual": {
      "decision": "changes_requested",
      "note": "整批备注，可为空",
      "updatedAt": "2026-12-27T10:18:34.000Z",
      "items": {
        "qa-01-project-hub": { "decision": "approved", "note": "" },
        "qa-02-empty-editor": { "decision": "changes_requested", "note": "第 02 张需要改的具体位置" },
        "qa-03-gizmo-cube": { "decision": "pending", "note": "" }
      }
    }
  }
}
```

- 枚举：`decision` 为 `pending`（待审/待判断）、`approved`（通过/同意验收）、`changes_requested`（需修改/退回修改）。
- `revision` 每次成功落盘递增，`updatedAt` 为服务器写入的 UTC ISO 时间；`note` 是用户原始意见，保留中文与换行。
- 页面配置在 [`review-data.js`](./review-data.js)：批次、标题、实机图、设计参考、原型和说明。后续要增加新的审核批次，只需追加一个批次对象（唯一 `id`、题头、`items`），不必改动页面逻辑；结果按批次/条目 id 累积保存。

## 文件怎么分工

| 文件 | 作用 |
| --- | --- |
| [`index.html`](./index.html) | 静态页面骨架 |
| [`styles.css`](./styles.css) | 暗色编辑台视觉与响应式布局 |
| [`app.js`](./app.js) | 渲染、查看器、勾选联动、自动保存/离线重连与导出 |
| [`review-data.js`](./review-data.js) | 当前审核批次与图片索引（唯一需要日常更新的内容清单） |
| `review-results.json` | 运行期结果，自动生成并忽略提交 |
| [`scripts/review_hub_server.mjs`](../../scripts/review_hub_server.mjs) | 固定回环端口的保存桥（只接受配置内的 key，限制来源、方法与数据大小） |

旧的一次性 `docs/stitch_v07/review.html` 已由本目录取代；原始设计 PNG 与交互原型仍留在 `docs/stitch_v07/`，实机图在 `docs/qa_v07/`。
