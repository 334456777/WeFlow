"""repovec：为 git 仓库建立向量空间（embedding 索引）。"""
from .index import RepoIndex
from .store import Hit

__all__ = ["RepoIndex", "Hit"]
__version__ = "0.1.0"
