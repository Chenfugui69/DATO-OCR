//! PDF 一页页渲染成位图（批量识字用）。
//!
//! 用系统自带的 Windows.Data.Pdf（WinRT）：`StorageFile` → `PdfDocument` → 每页渲染成 PNG 流，
//! 再解码成 RGBA。不另加依赖。文档对象只在批量识字那条后台线程里用。

use std::path::Path;

use image::RgbaImage;
use windows::core::HSTRING;
use windows::Data::Pdf::{PdfDocument as WinPdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};

use crate::error::{AppError, AppResult};

/// `PdfPage.Size` 是 DIP（1/96 英寸），上层统一用点（1/72 英寸）
const POINTS_PER_DIP: f64 = 72.0 / 96.0;

pub struct PdfDocument(WinPdfDocument);

impl PdfDocument {
    pub fn open(path: &Path) -> AppResult<Self> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))
            .and_then(|op| op.join())
            .map_err(|e| {
                tracing::warn!("打开 PDF 文件失败：{e}");
                AppError::msg("打不开这个 PDF")
            })?;
        // 设了打开密码的 PDF 在这里就会失败（系统报"密码不对"），和文件坏了一起报
        let doc = WinPdfDocument::LoadFromFileAsync(&file)
            .and_then(|op| op.join())
            .map_err(|e| {
                tracing::warn!("解析 PDF 失败：{e}");
                AppError::msg("打不开这个 PDF（可能设了打开密码，或者文件已损坏）")
            })?;
        Ok(Self(doc))
    }

    pub fn page_count(&self) -> usize {
        self.0.PageCount().unwrap_or(0) as usize
    }

    /// 这一页显示出来的大小（点，1/72 英寸）：系统按裁切框和页面旋转算好的
    pub fn page_size(&self, index: usize) -> AppResult<(f64, f64)> {
        let page = self.0.GetPage(index as u32)?;
        let size = page.Size();
        let _ = page.Close();
        let size = size?;
        Ok((
            f64::from(size.Width) * POINTS_PER_DIP,
            f64::from(size.Height) * POINTS_PER_DIP,
        ))
    }

    /// 把这一页画成 `width`×`height` 的位图（系统默认白底）。
    pub fn render_page(&self, index: usize, width: u32, height: u32) -> AppResult<RgbaImage> {
        if width == 0 || height == 0 {
            return Err(AppError::msg("这一页是空的"));
        }
        let page = self.0.GetPage(index as u32)?;
        let rendered = render_png(&page, width, height);
        // 页面对象占着解析出来的内容，用完马上关
        let _ = page.Close();
        let png = rendered?;
        crate::imaging::decode(&png)
    }
}

/// 渲染成 PNG 字节（`PdfPageRenderOptions` 默认就是 PNG 编码）
fn render_png(page: &windows::Data::Pdf::PdfPage, width: u32, height: u32) -> AppResult<Vec<u8>> {
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(width)?;
    options.SetDestinationHeight(height)?;
    let stream = InMemoryRandomAccessStream::new()?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)?.join()?;
    let len = u32::try_from(stream.Size()?).map_err(|_| AppError::msg("PDF 页面太大"))?;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let loaded = reader.LoadAsync(len)?.join()?;
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes)?;
    let _ = stream.Close();
    Ok(bytes)
}
