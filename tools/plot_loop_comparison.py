import argparse
import matplotlib.pyplot as plt
import numpy as np
from pathlib import Path

parser = argparse.ArgumentParser(description="绘制循环接缝「修复前 / 修复后」波形对比图。")
parser.add_argument(
    "--out",
    type=Path,
    default=Path("tmp/loop_comparison.png"),
    help="输出 PNG 路径，默认写到仓库内 tmp/ 目录",
)
args = parser.parse_args()

# 设置中文字体与暗色高级质感
plt.rcParams['font.sans-serif'] = ['Microsoft YaHei', 'SimHei']
plt.rcParams['axes.unicode_minus'] = False
plt.style.use('dark_background')

fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(11, 7), dpi=150)
fig.patch.set_facecolor('#14171c')
ax1.set_facecolor('#1a1f26')
ax2.set_facecolor('#1a1f26')

# 模拟 25% 脉冲波的一个周期 (周期长度 100 采样点)
period = 100
duty = 25

# ----------------- 子图 1：修复前（回跳出现断崖） -----------------
# 设循环区末尾停在周期的 80% 处 (低电平 -0.8)，回跳到开头 0% 处 (高电平 +0.8)
t1 = np.arange(0, 150)
# 循环回跳前一段 (末尾，全是低电平)
wave_before_jump = np.full(50, -0.8)
# 循环回跳后一段 (开头，高电平持续 25 点，然后变低电平)
wave_after_jump = np.array([0.8 if i < duty else -0.8 for i in range(100)])
wave1 = np.concatenate([wave_before_jump, wave_after_jump])

time_axis1 = np.arange(-50, 100)

ax1.plot(time_axis1, wave1, color='#ff5252', lw=2.2, label='播放时真实音频流')
# 标出接缝跳变
ax1.axvline(0, color='#ffb142', linestyle='--', lw=1.5, alpha=0.8)
ax1.annotate('[炸音根源] 循环回跳瞬时断崖！\n(-0.8 瞬间跳到 +0.8)\n扬声器剧烈冲击产生高频炸音',
             xy=(0, 0.0), xytext=(12, 0.3),
             arrowprops=dict(facecolor='#ff5252', shrink=0.08, width=2, headwidth=8),
             fontsize=11, color='#ff7979', fontweight='bold',
             bbox=dict(boxstyle="round,pad=0.5", facecolor="#2c1a1d", edgecolor="#ff5252"))

ax1.set_title('【修复前】切点未对齐周期：循环接缝发生相位断崖（炸音产生）', fontsize=13, color='#ff7979', pad=12, fontweight='bold')
ax1.set_ylabel('振幅 (Amplitude)', fontsize=10, color='#a0a0a0')
ax1.set_ylim(-1.2, 1.2)
ax1.grid(True, linestyle=':', alpha=0.3, color='#888888')
ax1.text(-45, -1.05, '← loop_end 结束前 (低电平)', color='#a0a0a0', fontsize=9)
ax1.text(5, -1.05, 'loop_start 回跳后 (高电平) →', color='#a0a0a0', fontsize=9)

# ----------------- 子图 2：修复后（平稳高电平中心切片） -----------------
# 循环回跳前停在高电平中心 (0.125 周期处)，回跳到高电平中心
wave_before_jump2 = np.full(50, 0.8) # 回跳前在高电平平台
wave_after_jump2 = np.array([0.8 if i < (duty - 12) else -0.8 for i in range(100)]) # 衔接后继续走完高电平
# 再补一段完整周期以展示平滑
wave2 = np.concatenate([wave_before_jump2, wave_after_jump2])

time_axis2 = np.arange(-50, 100)

ax2.plot(time_axis2, wave2, color='#2ed573', lw=2.2, label='播放时真实音频流')
ax2.axvline(0, color='#70a1ff', linestyle='--', lw=1.5, alpha=0.8)
ax2.annotate('[完全平滑] 完美无缝连接！\n(回跳前 = +0.8, 回跳后 = +0.8)\n振幅差 = 0，物理级无爆音',
             xy=(0, 0.8), xytext=(15, 0.2),
             arrowprops=dict(facecolor='#2ed573', shrink=0.08, width=2, headwidth=8),
             fontsize=11, color='#7bed9f', fontweight='bold',
             bbox=dict(boxstyle="round,pad=0.5", facecolor="#142c1d", edgecolor="#2ed573"))

ax2.set_title('【修复后】整周期锁定 + 平稳平台中心切片：跨接缝跳变精确为 0（绝对平滑）', fontsize=13, color='#7bed9f', pad=12, fontweight='bold')
ax2.set_xlabel('采样点时间轴 (帧)', fontsize=10, color='#a0a0a0')
ax2.set_ylabel('振幅 (Amplitude)', fontsize=10, color='#a0a0a0')
ax2.set_ylim(-1.2, 1.2)
ax2.grid(True, linestyle=':', alpha=0.3, color='#888888')
ax2.text(-45, -1.05, '← loop_end 结束前 (平稳平台)', color='#a0a0a0', fontsize=9)
ax2.text(5, -1.05, 'loop_start 回跳后 (平稳平台) →', color='#a0a0a0', fontsize=9)

plt.tight_layout()

# 保存到仓库内 tmp/（或用 --out 指定）
args.out.parent.mkdir(parents=True, exist_ok=True)
fig.savefig(str(args.out), bbox_inches='tight')

print(f"绘制完成：{args.out}")
