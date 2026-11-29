# 合成的 HEVC 码流

`src/hevc.rs` 和 `tests/image_e2e.rs` 的测试输入：ffmpeg 的 `testsrc2` 图案的第一帧，用 libx265 编码，以及 ffmpeg 解码它得到的结果。图像大小为 70x46，这个尺寸要用到一致性窗口（conformance window）。不含真实的微信数据。

```sh
ffmpeg -f lavfi -i testsrc2=size=70x46:rate=1 -frames:v 1 -pix_fmt yuvj420p -color_range pc \
  -c:v libx265 -x265-params log-level=none:info=0 -f hevc full_range.hevc
ffmpeg -f lavfi -i testsrc2=size=70x46:rate=1 -frames:v 1 -pix_fmt yuv420p -color_range tv \
  -c:v libx265 -x265-params log-level=none:info=0 -f hevc limited_range.hevc
ffmpeg -f hevc -i full_range.hevc -frames:v 1 -f rawvideo -pix_fmt yuvj420p full_range.yuv
ffmpeg -f hevc -i limited_range.hevc -frames:v 1 -f rawvideo -pix_fmt yuv420p limited_range.yuv
```

其他排列和位深的码流，属于 Main 10 和范围扩展（range extensions）档次。文件名是 `<像素格式>_<full|limited>`，像素格式不带末尾的 `le`：

```sh
for spec in "yuv420p10le pc yuv420p10_full" "yuv420p10le tv yuv420p10_limited" "yuv422p pc yuv422p_full" \
            "yuv444p tv yuv444p_limited" "gray10le pc gray10_full"; do
  set -- $spec
  ffmpeg -f lavfi -i testsrc2=size=70x46:rate=1 -frames:v 1 -pix_fmt $1 -color_range $2 \
    -c:v libx265 -x265-params log-level=none:info=0 -f hevc $3.hevc
  ffmpeg -f hevc -i $3.hevc -frames:v 1 -f rawvideo -pix_fmt $1 $3.yuv
done
```

`.yuv` 文件按平面排列；10 位的样本各占两个字节，小端序。
