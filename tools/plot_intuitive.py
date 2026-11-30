import argparse
import matplotlib.pyplot as plt
import matplotlib.patches as patches
from pathlib import Path

parser = argparse.ArgumentParser(description="绘制「炸音 / 无缝循环」的直观对比图。")
parser.add_argument(
    "--out",
    type=Path,
    default=Path("tmp/loop_intuitive.png"),
    help="输出 PNG 路径，默认写到仓库内 tmp/ 目录",
)
args = parser.parse_args()

# 设置字体与风格
plt.rcParams['font.sans-serif'] = ['Microsoft YaHei', 'SimHei']
plt.rcParams['axes.unicode_minus'] = False

fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(10, 6.2), dpi=140)
fig.patch.set_facecolor('#0f1115')
ax1.set_facecolor('#181b22')
ax2.set_facecolor('#181b22')

# ----------------- 图 1：炸音原理（断崖绊脚） -----------------
# 画路面：左边高，右边低
ax1.plot([-4, 0], [1, 1], color='#ff4757', lw=6)       # 高路面
ax1.plot([0, 0], [1, -1], color='#ff4757', lw=6, linestyle=':') # 垂直断崖
ax1.plot([0, 4], [-1, -1], color='#ff4757', lw=6)     # 低路面

# 画一个小滑块/小车开到边缘
ax1.add_patch(patches.Rectangle((-1.2, 1.1), 0.8, 0.5, facecolor='#ffa502', edgecolor='#ffffff', lw=1.5))
ax1.text(-0.8, 1.35, '音频播放头 ──>', color='#ffffff', fontsize=10, ha='center', fontweight='bold')

# 标注摔跤/冲击
ax1.text(0.3, 0.0, '【咔哒！】\n垂直掉下断崖！\n两端高度差极大，扬声器被狠踹一脚',
         color='#ff6b81', fontsize=12, fontweight='bold', va='center',
         bbox=dict(boxstyle="round,pad=0.5", facecolor="#2f1419", edgecolor="#ff4757"))

ax1.set_title('之前：接头高度对不上，就像平路突然变成悬崖（导致炸音）', fontsize=13, color='#ff6b81', pad=10, fontweight='bold')
ax1.set_xlim(-4, 4)
ax1.set_ylim(-1.8, 2.0)
ax1.axis('off')

# ----------------- 图 2：无缝原理（一马平川） -----------------
# 画路面：全平
ax2.plot([-4, 4], [0.5, 0.5], color='#2ed573', lw=6)   # 一整条平路

# 画接缝标记
ax2.axvline(0, color='#70a1ff', lw=2, linestyle='--')
ax2.text(0, -0.3, '接缝处 (接头完全齐平)', color='#70a1ff', fontsize=10, ha='center')

# 画小滑块顺利滑行
ax2.add_patch(patches.Rectangle((-0.4, 0.6), 0.8, 0.5, facecolor='#ffa502', edgecolor='#ffffff', lw=1.5))
ax2.text(0, 0.85, '音频播放头 ──>', color='#ffffff', fontsize=10, ha='center', fontweight='bold')

# 标注一马平川
ax2.text(1.2, 1.3, '【完全无声】\n两边路面一模一样高！\n播放头滑过去毫无颠簸',
         color='#7bed9f', fontsize=12, fontweight='bold', va='center',
         bbox=dict(boxstyle="round,pad=0.5", facecolor="#142f1f", edgecolor="#2ed573"))

ax2.set_title('现在：把接头选在一马平川的平地上（差值为 0，彻底无声）', fontsize=13, color='#7bed9f', pad=10, fontweight='bold')
ax2.set_xlim(-4, 4)
ax2.set_ylim(-1.2, 2.0)
ax2.axis('off')

plt.tight_layout()

# 保存到仓库内 tmp/（或用 --out 指定）
args.out.parent.mkdir(parents=True, exist_ok=True)
fig.savefig(str(args.out), bbox_inches='tight')
print(f"直观对比图绘制完成：{args.out}")
