/* Review desk content. Add future human-approval batches here; keep each id stable. */
window.REVIEW_HUB = {
  project: "09-rust-engine",
  api: {
    url: "http://127.0.0.1:47321/api/review-results",
    key: "a378077fe714e910a1a0e4cfe67951c7"
  },
  batches: [
    {
      id: "phase-7d-visual",
      index: "01",
      short: "Phase 7D",
      navTitle: "界面视觉签收",
      tag: "BATCH 01 · VISUAL ACCEPTANCE",
      title: "Phase 7D · 界面视觉签收",
      summary: "请对照 Stitch 设计参考，确认 Project Hub 与 Level Editor 的 3 张 v0.7.0 实机截图是否可以验收。",
      scope: "本轮只差视觉签收；代码、47 项测试与 Release 构建已经通过。",
      approveHint: "同意表示三张截图可验收；随后我会把 Phase 7D 标为完成。",
      items: [
        {
          id: "qa-01-project-hub",
          index: "01",
          title: "Project Hub · 启动中心",
          lead: "检查品牌区、最近项目、模板选择与新建项目入口。",
          image: "../qa_v07/qa_01_project_hub.png",
          width: 1456,
          height: 939,
          label: "实机截图",
          alt: "v0.7.0 真机运行时的 Project Hub 启动中心截图",
          reference: "../stitch_v07/01_project_hub.png",
          referenceLabel: "Stitch · Project Hub 设计稿",
          referenceAlt: "Project Hub 的 Stitch 设计参考图",
          prototype: "../stitch_v07/01_project_hub.html"
        },
        {
          id: "qa-02-empty-editor",
          index: "02",
          title: "Level Editor · Empty 3D",
          lead: "检查五区布局与空场景：默认只应有天空和地网，不应出现演示方块。",
          image: "../qa_v07/qa_02_level_editor_empty.png",
          width: 1456,
          height: 939,
          label: "实机截图",
          alt: "v0.7.0 真机运行时的 Level Editor Empty 3D 空场景截图",
          reference: "../stitch_v07/02_level_editor.png",
          referenceLabel: "Stitch · Level Editor 设计稿",
          referenceAlt: "Level Editor 的 Stitch 设计参考图",
          prototype: "../stitch_v07/02_level_editor.html"
        },
        {
          id: "qa-03-gizmo-cube",
          index: "03",
          title: "Level Editor · Gizmo 与测试方块",
          lead: "检查选中测试方块后的三轴 Gizmo 方向、材质表现与视口叠加层。",
          image: "../qa_v07/qa_03_gizmo_cube.png",
          width: 1456,
          height: 939,
          label: "实机截图",
          alt: "v0.7.0 真机运行时的 Level Editor 测试方块与三轴 Gizmo 截图",
          reference: "../stitch_v07/02_level_editor.png",
          referenceLabel: "Stitch · Level Editor 设计稿",
          referenceAlt: "Level Editor 的 Stitch 设计参考图",
          prototype: "../stitch_v07/02_level_editor.html"
        }
      ]
    }
  ]
};
