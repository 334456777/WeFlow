# 基准账号的合成 HEVC 帧

基准账号的 WXGF 图片（`src/fixture/bench/files.rs`，#1221）：每个文件是一幅帧内编码的图像，内容是 ffmpeg 生成的图案，用 libx265 编码（ffmpeg 7.1.1）。不含真实的微信数据。

它们的大小按 `wxgf_coverage_probe` 在一个真实账号上得到的汇总选取：这个账号的 WXGF 图片，亮度样本数的中位数是 120 万（第 10 到第 90 百分位数在 34 万到 310 万之间），8 位 4:2:0，每个亮度样本约 0.3 比特，HEVC 码流几乎占满整个 `.dat`。基准账号的每个 WXGF 文件取放得进它的文件大小的最大一帧，所以每一帧代表一段文件大小的图片：

| 帧 | 亮度样本数 | 字节数 | 每个亮度样本的比特数 |
|---|---:|---:|---:|
| `wxgf_800x480.hevc` | 384,000 | 11,279 | 0.23 |
| `wxgf_672x1200.hevc` | 806,400 | 30,603 | 0.30 |
| `wxgf_1600x900.hevc` | 1,440,000 | 49,699 | 0.28 |
| `wxgf_1920x1080.hevc` | 2,073,600 | 75,049 | 0.29 |
| `wxgf_2048x1152.hevc` | 2,359,296 | 145,781 | 0.49 |
| `wxgf_1152x2048.hevc` | 2,359,296 | 248,444 | 0.84 |

全部用 Main 档次（profile）编码：libx265 把它的静止图像档次写成范围扩展（range extensions）档次，而真实的 WXGF 图片几乎都不是范围扩展；单幅帧内编码的图像按 Main 档次解码，结果与静止图像档次相同。每一帧都用下面的命令编码：

```sh
ffmpeg -f lavfi -i "<pattern>" -frames:v 1 -pix_fmt yuvj420p -color_range pc -c:v libx265 -profile:v main \
  -x265-params crf=<crf>:log-level=none:info=0 -f hevc <frame>.hevc
```

| 帧 | CRF | 图案 |
|---|---:|---|
| `wxgf_800x480` | 47 | `mandelbrot=size=800x480:rate=1:start_scale=1.2,noise=alls=10:allf=t:all_seed=1` |
| `wxgf_672x1200` | 39 | `mandelbrot=size=672x1200:rate=1:start_scale=0.3:start_x=-0.16:start_y=1.04:inner=convergence` |
| `wxgf_1600x900` | 42 | `mandelbrot=size=1600x900:rate=1:start_scale=0.9:start_x=-0.55:start_y=0.0,noise=alls=4:allf=t:all_seed=1` |
| `wxgf_1920x1080` | 39 | `mandelbrot=size=1920x1080:rate=1:start_scale=0.4:start_x=-0.74:start_y=0.15,noise=alls=8:allf=t:all_seed=1` |
| `wxgf_2048x1152` | 42 | `mandelbrot=size=2048x1152:rate=1:start_scale=0.05:start_x=-0.7436:start_y=0.1318` |
| `wxgf_1152x2048` | 42 | `life=size=1152x2048:rate=1:ratio=0.4:seed=5:mold=10:life_color=#c0a080:death_color=#203040:mold_color=#406030,gblur=sigma=0.8,noise=alls=14:allf=t:all_seed=1` |
