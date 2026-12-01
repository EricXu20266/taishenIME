#!/usr/bin/env bash
set -euo pipefail

# 二期 §5.4 判别式微调 & §5.5 软标签蒸馏 GPU 训练机统一启动脚本
# 用法：
#   bash tools/lm_train/run_p2_gpu.sh check
#   bash tools/lm_train/run_p2_gpu.sh P2_D1_disc_lr5e5
#   bash tools/lm_train/run_p2_gpu.sh all_disc
#   TEACHER_MODEL=Qwen/Qwen2.5-7B bash tools/lm_train/run_p2_gpu.sh score_teacher
#   bash tools/lm_train/run_p2_gpu.sh all_kd

SLOT="${1:-P2_D1_disc_lr5e5}"
KIT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$KIT_ROOT"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "$PYTHON_BIN" >/dev/null 2>&1; then
  PYTHON_BIN="python"
fi

SEED="${SEED:-42}"
AMP_MODE="${AMP_MODE:-auto}"
GROUP_BATCH="${GROUP_BATCH:-32}"
GRAD_ACCUM="${GRAD_ACCUM:-2}"
EPOCHS="${EPOCHS:-2}"
W_NN="${W_NN:-1.2}"
TEACHER_MODEL="${TEACHER_MODEL:-Qwen/Qwen2.5-7B}"
TEACHER_BATCH_CANDS="${TEACHER_BATCH_CANDS:-256}"
EXTRA_ARGS="${EXTRA_ARGS:-}"

VOCAB="$KIT_ROOT/data/vocab.json"
INIT_CKPT="$KIT_ROOT/init/best.pt"
DISC_POOL="$KIT_ROOT/data/disc/disc_train_pool.jsonl"
TEACHER_SCORES="${TEACHER_SCORES:-$KIT_ROOT/data/disc/teacher_scores.jsonl}"
EVAL_DEV2000="$KIT_ROOT/eval/dev2000_b2_multi/blind_nbest.jsonl"
EVAL_B500="$KIT_ROOT/eval/b500_b2_multi/blind_nbest.jsonl"
T0_PERM="$KIT_ROOT/eval/t0_probe/perm_map.json"
T0_REP="$KIT_ROOT/eval/t0_probe/t0_report_150.json"

run_preflight() {
  echo "=== [1/3] 校验二期训练套件完整性 ==="
  "$PYTHON_BIN" tools/lm_train/pack_train_kit.py verify --kit-dir "$KIT_ROOT"

  echo "=== [2/3] 检测 PyTorch / CUDA 环境 ==="
  "$PYTHON_BIN" -c "import torch, numpy; print('torch=', torch.__version__, 'cuda=', torch.cuda.is_available(), 'dev=', torch.cuda.get_device_name(0) if torch.cuda.is_available() else 'cpu', 'bf16=', torch.cuda.is_bf16_supported() if torch.cuda.is_available() else False)"

  echo "=== [3/3] 运行工具链单元测试 ==="
  "$PYTHON_BIN" -m unittest discover -s tools/lm_train -p "test_*.py"
}

run_score_teacher() {
  echo "=== §5.5 本地老师大模型打分: model=$TEACHER_MODEL -> $TEACHER_SCORES ==="
  "$PYTHON_BIN" tools/lm_train/score_teacher_local.py \
    --model "$TEACHER_MODEL" \
    --disc-pool "$DISC_POOL" \
    --out "$TEACHER_SCORES" \
    --batch-cands "$TEACHER_BATCH_CANDS" \
    --resume $EXTRA_ARGS
}

run_slot() {
  local name="$1"
  local out_dir="$KIT_ROOT/runs/$name"
  local eval_list=("$EVAL_DEV2000")
  if [[ -f "$EVAL_B500" ]]; then
    eval_list+=("$EVAL_B500")
  fi
  local t0_args=()
  if [[ -f "$T0_PERM" && -f "$T0_REP" ]]; then
    t0_args+=(--t0-perm-map "$T0_PERM" --t0-report "$T0_REP")
  fi

  local common_args=(
    --init-ckpt "$INIT_CKPT"
    --disc-pool "$DISC_POOL"
    --domain-dirs "lccc=$KIT_ROOT/data/lccc" "c4=$KIT_ROOT/data/c4"
    --domain-weights "lccc=0.50,c4=0.50"
    --vocab "$VOCAB"
    --out-dir "$out_dir"
    --eval-nbest "${eval_list[@]}"
    "${t0_args[@]}"
    --top-n 16
    --w-nn "$W_NN"
    --group-batch-size "$GROUP_BATCH"
    --grad-accum "$GRAD_ACCUM"
    --epochs "$EPOCHS"
    --seed "$SEED"
    --device auto
    --amp "$AMP_MODE"
  )

  case "$name" in
    P2_D1_disc_lr5e5)
      "$PYTHON_BIN" tools/lm_train/train_disc.py "${common_args[@]}" \
        --ce-alpha 0.25 --lr 5e-5 --kd-beta 0.0 $EXTRA_ARGS
      ;;
    P2_D2_disc_lr2e5_upw)
      "$PYTHON_BIN" tools/lm_train/train_disc.py "${common_args[@]}" \
        --ce-alpha 0.25 --lr 2e-5 --kd-beta 0.0 \
        --cat-weights "homophone_de=1.4,homophone_pronoun=1.4,homophone_zai=1.3,homophone_misc=1.2" \
        --hard-boost 1.3 $EXTRA_ARGS
      ;;
    P2_D3_kd_pure)
      if [[ ! -f "$TEACHER_SCORES" ]]; then
        echo "错误: 缺少老师软标签 $TEACHER_SCORES，请先执行 score_teacher" >&2
        exit 2
      fi
      "$PYTHON_BIN" tools/lm_train/train_disc.py "${common_args[@]}" \
        --teacher-scores "$TEACHER_SCORES" \
        --ce-alpha 0.25 --lr 5e-5 --kd-beta 0.50 --kd-temp 2.0 --kd-mode pure_nn $EXTRA_ARGS
      ;;
    P2_D4_kd_fused)
      if [[ ! -f "$TEACHER_SCORES" ]]; then
        echo "错误: 缺少老师软标签 $TEACHER_SCORES，请先执行 score_teacher" >&2
        exit 2
      fi
      "$PYTHON_BIN" tools/lm_train/train_disc.py "${common_args[@]}" \
        --teacher-scores "$TEACHER_SCORES" \
        --ce-alpha 0.25 --lr 5e-5 --kd-beta 0.50 --kd-temp 2.0 --kd-mode fused --teacher-w 1.0 $EXTRA_ARGS
      ;;
    P2_D5_kd_weak)
      if [[ ! -f "$TEACHER_SCORES" ]]; then
        echo "错误: 缺少弱软标签 $TEACHER_SCORES" >&2
        exit 2
      fi
      "$PYTHON_BIN" tools/lm_train/train_disc.py "${common_args[@]}" \
        --teacher-scores "$TEACHER_SCORES" \
        --ce-alpha 0.25 --lr 5e-5 --kd-beta 0.45 --kd-temp 1.5 --kd-mode weak_probs $EXTRA_ARGS
      ;;
    *)
      echo "未知二期实验槽位: $name（可选: check | score_teacher | P2_D1_disc_lr5e5 | P2_D2_disc_lr2e5_upw | P2_D3_kd_pure | P2_D4_kd_fused | P2_D5_kd_weak | all_disc | all_kd）" >&2
      exit 1
      ;;
  esac
}

case "$SLOT" in
  check)
    run_preflight
    ;;
  score_teacher)
    run_preflight
    run_score_teacher
    ;;
  all_disc)
    run_preflight
    for s in P2_D1_disc_lr5e5 P2_D2_disc_lr2e5_upw; do
      run_slot "$s"
    done
    ;;
  all_kd)
    run_preflight
    for s in P2_D1_disc_lr5e5 P2_D2_disc_lr2e5_upw P2_D3_kd_pure P2_D4_kd_fused; do
      run_slot "$s"
    done
    ;;
  *)
    run_preflight
    run_slot "$SLOT"
    ;;
esac
