//! 在恒定内存（constant memory）的工作表上写出 `rows` 行（默认 20001 行）的合成工作簿。
//! 写之前先打印这种工作表存放行的临时目录是否存在、是否就是 `TMP`、能否写入文件。不打开任何微信数据。
//! 用法：`xlsx_probe <output.xlsx> [rows]`
#![expect(clippy::expect_used, reason = "探针用 panic 报告失败")]
use rust_xlsxwriter::Workbook;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let output = args.next().expect("xlsx_probe <output.xlsx> [rows]");
    let rows: u32 = args.next().map_or(Ok(20_001), |s| s.parse())?;
    let temp = std::env::temp_dir();
    println!(
        "temp directory exists: {}; equals TMP: {}",
        temp.is_dir(),
        std::env::var_os("TMP").is_some_and(|v| temp == v)
    );
    let marker = temp.join(format!("weflow-xlsx-probe-{}.tmp", std::process::id()));
    let ordinary = std::fs::write(&marker, b"synthetic");
    println!("ordinary temporary write: {ordinary:?}");
    if ordinary.is_ok() {
        std::fs::remove_file(&marker)?;
    }
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet_with_constant_memory()?;
    for row in 0..rows {
        sheet.write_number(row, 0, f64::from(row))?;
        sheet.write_string(row, 1, "synthetic fixture")?;
    }
    workbook.save(output)?;
    println!("synthetic workbook saved: {rows} rows");
    Ok(())
}
