"""Package the Python brain as a standalone program, so people who install Agya
don't need Python.

    cd brain
    uv run --group build python packaging/build_brain.py

Output: src-tauri/resources/agya-brain/agya-brain.exe (+ its libraries). The Tauri
installer bundles that folder, and the installed app starts it instead of Python.
"""

from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

BRAIN = Path(__file__).resolve().parents[1]
OUT = BRAIN.parent / "src-tauri" / "resources"
WORK = BRAIN / "build" / "pyinstaller"

# Packages that bring their own DLLs or data files (models, ONNX, PortAudio…).
COLLECT_ALL = ["faster_whisper", "ctranslate2", "onnxruntime", "av", "tokenizers", "_sounddevice_data"]
# Imported only inside functions, so PyInstaller can't see them.
HIDDEN = [
    "agya_brain.llm.anthropic_provider",
    "agya_brain.voice",
    "agya_brain.voice.wake",
    "agya_brain.voice.tts",
    "agya_brain.voice.stt",
    "agya_brain.voice.recorder",
    "sounddevice",
    "comtypes.client",
    "winsound",
]
# Never needed at runtime; keeps the download smaller.
EXCLUDE = ["pytest", "tkinter", "matplotlib", "IPython", "PIL", "scipy", "pandas"]


def main() -> None:
    target = OUT / "agya-brain"
    if target.exists():
        shutil.rmtree(target)
    args = [
        sys.executable, "-m", "PyInstaller", str(BRAIN / "packaging" / "entry.py"),
        "--name", "agya-brain",
        "--onedir",  # a folder, not one big .exe: starts in ~1 s instead of unpacking every launch
        "--console",  # stdin/stdout are how the app talks to it (it's started hidden)
        "--noconfirm",
        "--clean",
        "--distpath", str(OUT),
        "--workpath", str(WORK),
        "--specpath", str(WORK),
        "--paths", str(BRAIN),
        "--icon", str(BRAIN.parent / "src-tauri" / "icons" / "icon.ico"),
    ]
    for pkg in COLLECT_ALL:
        args += ["--collect-all", pkg]
    for mod in HIDDEN:
        args += ["--hidden-import", mod]
    for mod in EXCLUDE:
        args += ["--exclude-module", mod]
    subprocess.run(args, check=True, cwd=BRAIN)
    size = sum(f.stat().st_size for f in target.rglob("*") if f.is_file())
    print(f"\nBrain packaged: {target / 'agya-brain.exe'} ({size / 1e6:.0f} MB, {sum(1 for _ in target.rglob('*'))} files)")


if __name__ == "__main__":
    main()
