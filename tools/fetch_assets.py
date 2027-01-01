#!/usr/bin/env python3
"""下载并校验编译所需的内嵌资源（ONNX Runtime 运行库与 PP-OCR 识别模型）。

资源不入库（.gitignore 排除 assets/），克隆后首次构建运行本脚本即可；
已存在且 SHA-256 匹配的文件会跳过，可离线增量构建。
"""
import hashlib
import io
import os
import sys
import urllib.request
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ASSETS = os.path.join(ROOT, "assets")
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) keyword-ocr-clicker-assets"

ORT_ZIP_URL = "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-win-x64-1.32.0.zip"
ORT_ZIP_PREFIX = "onnxruntime-win-x64-1.32.0/"

ITEMS = [
    {
        "path": "onnxruntime.dll",
        "from_zip": "lib/onnxruntime.dll",
        "sha256": "348c3d29d6995eee37e3451825eaddb7ea7400be3afda6ca2286b12bc775f042",
        "source": ORT_ZIP_URL,
        "note": "ONNX Runtime 1.32.0 win-x64 CPU 运行库（MIT）",
    },
    {
        "path": "LICENSE.onnxruntime.txt",
        "from_zip": "LICENSE",
        "sha256": None,
        "source": ORT_ZIP_URL,
        "note": "ONNX Runtime 许可文本",
    },
    {
        "path": "ThirdPartyNotices.onnxruntime.txt",
        "from_zip": "ThirdPartyNotices.txt",
        "sha256": None,
        "source": ORT_ZIP_URL,
        "note": "ONNX Runtime 第三方声明",
    },
    {
        "path": "PP-OCRv6_rec_tiny.onnx",
        "sha256": "e16e242de5937ad92609223f19bc2aff3727ee40b095f996907c24749bad251b",
        "source": "https://huggingface.co/m92/rapidocr-pp-ocrv6-tiny-onnx/resolve/main/PP-OCRv6_rec_tiny.onnx",
        "note": "PP-OCRv6 rec tiny 快路径模型（内嵌字典，Apache-2.0）",
    },
    {
        "path": "ch_PP-OCRv4_rec_infer.onnx",
        "sha256": "48fc40f24f6d2a207a2b1091d3437eb3cc3eb6b676dc3ef9c37384005483683b",
        "source": "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx",
        "note": "PP-OCRv4 rec 复核模型（内嵌字典，Apache-2.0）",
    },
]


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def fetch(url):
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=120) as r:
        return r.read()


def atomic_write(path, data):
    tmp = path + ".tmp"
    with open(tmp, "wb") as f:
        f.write(data)
    os.replace(tmp, path)


def main():
    os.makedirs(ASSETS, exist_ok=True)
    zip_bytes = None
    changed = False
    for item in ITEMS:
        target = os.path.join(ASSETS, item["path"])
        want = item["sha256"]
        if os.path.exists(target):
            if want is None or sha256_file(target) == want:
                print(f"[ok] {item['path']}")
                continue
            print(f"[stale] {item['path']} 哈希不匹配，重新下载")
        try:
            if "from_zip" in item:
                if zip_bytes is None:
                    print(f"[dl] {ORT_ZIP_URL}")
                    zip_bytes = fetch(ORT_ZIP_URL)
                with zipfile.ZipFile(io.BytesIO(zip_bytes)) as z:
                    data = z.read(ORT_ZIP_PREFIX + item["from_zip"])
            else:
                print(f"[dl] {item['source']}")
                data = fetch(item["source"])
        except Exception as e:
            print(f"[error] 下载 {item['path']} 失败：{e}")
            print("        请检查网络/代理后重试；离线构建可手动放置 assets/ 下同名文件。")
            return 1
        digest = hashlib.sha256(data).hexdigest()
        if want is not None and digest != want:
            print(f"[error] {item['path']} SHA-256 校验失败：得到 {digest}，期望 {want}")
            return 1
        atomic_write(target, data)
        print(f"[saved] {item['path']} ({len(data)} bytes) - {item['note']}")
        changed = True
    print("[done] assets ready" + (" (updated)" if changed else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main())
