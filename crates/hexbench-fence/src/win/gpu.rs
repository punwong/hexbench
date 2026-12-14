use super::*;

// ---------- GPU ----------

// 标题条图标的显示尺寸：lucide 的 24 网格按这个大小缩放，描边随之变成
// 2 / 24 * size，和网页里 `size={n}` 的 lucide 图标是同一个比例。
/// 标题条按钮的图标尺寸：网页里工具条按钮也用 16，三处（设置、面板、格子）一致。
pub(super) const FOLDER_ICON: f32 = 16.0;
/// 前进 / 后退箭头属于导航图标，比按钮图标大一号。
pub(super) const CHEVRON_ICON: f32 = 18.0;
pub(super) const SEARCH_ICON: f32 = 16.0;
pub(super) const VIEW_ICON: f32 = 16.0;
pub(super) const DOTS_ICON: f32 = 16.0;

/// 把 `icons.rs` 里的 24×24 折线烘成以原点为中心、按 `size` 缩放的几何体。
fn bake_icon(factory: &ID2D1Factory1, icon: &crate::icons::Icon, size: f32) -> Result<ID2D1PathGeometry> {
    let scale = size / 24.0;
    let geometry = unsafe { factory.CreatePathGeometry()? };
    let sink = unsafe { geometry.Open()? };
    let at = |point: (f32, f32)| Vector2 {
        X: (point.0 - 12.0) * scale,
        Y: (point.1 - 12.0) * scale,
    };
    for path in icon.paths {
        let Some((first, rest)) = path.split_first() else {
            continue;
        };
        unsafe {
            sink.BeginFigure(at(*first), D2D1_FIGURE_BEGIN_HOLLOW);
            for point in rest {
                sink.AddLine(at(*point));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
    }
    unsafe { sink.Close()? };
    Ok(geometry.into())
}

pub(super) struct Gpu {
    pub(super) _d3d: ID3D11Device,
    pub(super) _ctx: ID3D11DeviceContext,
    pub(super) device: ID2D1Device,
    /// 建 device 的那个工厂；每帧画手势轨迹要从它开路径几何。
    pub(super) factory: ID2D1Factory1,
    pub(super) dcomp: IDCompositionDevice,
    pub(super) dwrite: IDWriteFactory,
    pub(super) wic: IWICImagingFactory,
    pub(super) instance: HINSTANCE,
    pub(super) fmt_title: IDWriteTextFormat,
    /// 面包屑：12px 常规，单行，长了省略。
    pub(super) fmt_crumb: IDWriteTextFormat,
    /// 手势方向提示：「← 后退」这类小标签。
    pub(super) fmt_label: IDWriteTextFormat,
    pub(super) fmt_empty_title: IDWriteTextFormat,
    pub(super) fmt_empty: IDWriteTextFormat,
    /// 本地时区相对 UTC 的偏移（秒）和今年的年份：列表里的时间按本地时间画。
    pub(super) tz_offset: i64,
    pub(super) this_year: i32,
    /// 界面图标：和网页那边同一套 lucide 形状（见 `icons.rs`），
    /// 按各自的显示尺寸烘成几何体、以原点为中心，画的时候只平移。
    pub(super) icon_folder: ID2D1PathGeometry,
    pub(super) icon_chevron: ID2D1PathGeometry,
    pub(super) icon_search: ID2D1PathGeometry,
    pub(super) icon_grid: ID2D1PathGeometry,
    pub(super) icon_list: ID2D1PathGeometry,
    pub(super) icon_dots: ID2D1PathGeometry,
    /// 手势轨迹：圆头圆角，点再密也看不到接缝。
    pub(super) stroke: ID2D1StrokeStyle,
}

impl Gpu {
    pub(super) fn new() -> Result<Gpu> {
        unsafe {
            let mut d3d: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                Some(&mut ctx),
            )?;
            let d3d = d3d.unwrap();
            let ctx = ctx.unwrap();
            let dxgi: IDXGIDevice = d3d.cast()?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let device = factory.CreateDevice(&dxgi)?;
            let dcomp = DCompositionCreateDevice(&dxgi)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let module = GetModuleHandleW(None)?;
            let font = w!("Segoe UI Variable Text");
            let locale = w!("zh-CN");

            let fmt_title = dwrite.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5,
                locale,
            )?;
            fmt_title.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            fmt_title.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt_title.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
            set_trimming(&dwrite, &fmt_title)?;

            let fmt_crumb = dwrite.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.0,
                locale,
            )?;
            fmt_crumb.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            fmt_crumb.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt_crumb.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            set_trimming(&dwrite, &fmt_crumb)?;

            let fmt_label = dwrite.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.0,
                locale,
            )?;
            fmt_label.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            fmt_label.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt_label.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;

            let stroke = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES1 {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                },
                None,
            )?;

            let fmt_empty_title = dwrite.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5,
                locale,
            )?;
            fmt_empty_title.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            fmt_empty_title.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;

            let fmt_empty = dwrite.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.0,
                locale,
            )?;
            fmt_empty.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            fmt_empty.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;

            // 标题条图标：全部来自 lucide（网页那边用的是同一个图标集），
            // 按各自的显示尺寸烘成以原点为中心的几何体，画的时候只做平移。
            let icon_folder = bake_icon(&factory, &crate::icons::FOLDER, FOLDER_ICON)?;
            let icon_chevron = bake_icon(&factory, &crate::icons::CHEVRON_LEFT, CHEVRON_ICON)?;
            let icon_search = bake_icon(&factory, &crate::icons::SEARCH, SEARCH_ICON)?;
            let icon_grid = bake_icon(&factory, &crate::icons::LAYOUT_GRID, VIEW_ICON)?;
            let icon_list = bake_icon(&factory, &crate::icons::LIST, VIEW_ICON)?;
            let icon_dots = bake_icon(&factory, &crate::icons::ELLIPSIS, DOTS_ICON)?;

            Ok(Gpu {
                _d3d: d3d,
                _ctx: ctx,
                device,
                factory,
                dcomp,
                dwrite,
                wic,
                instance: HINSTANCE(module.0),
                fmt_title,
                fmt_crumb,
                fmt_label,
                fmt_empty_title,
                fmt_empty,
                tz_offset: local_offset_secs(),
                this_year: this_year_local(),
                icon_folder,
                icon_chevron,
                icon_search,
                icon_grid,
                icon_list,
                icon_dots,
                stroke: stroke.into(),
            })
        }
    }
}

pub(super) fn set_trimming(dwrite: &IDWriteFactory, format: &IDWriteTextFormat) -> Result<()> {
    let ellipsis = unsafe { dwrite.CreateEllipsisTrimmingSign(format)? };
    let trimming = DWRITE_TRIMMING {
        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        delimiter: 0,
        delimiterCount: 0,
    };
    unsafe { format.SetTrimming(&trimming, Some(&ellipsis)) }
}
