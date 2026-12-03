#!/usr/bin/env bash
set -euo pipefail

# P3 去偏判别式微调 GPU 训练机统一启动脚本（v0.2.0 封板候选）
# 用法：
#   bash tools/lm_train/run_p3_gpu.sh check
#   bash tools/lm_train/run_p3_gpu.sh P3_D1_debiased_lr2e5
#   bash tools/lm_train/run_p3_gpu.sh all_p3

SLOT="${1:-P3_D1_debiased_lr2e5}"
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
EXTRA_ARGS="${EXTRA_ARGS:-}"

VOCAB="$KIT_ROOT/data/vocab.json"
INIT_CKPT="$KIT_ROOT/init/best.pt"
DISC_POOL="$KIT_ROOT/data/disc/disc_train_pool.jsonl"
EVAL_DEV2000="$KIT_ROOT/eval/dev2000_b2_tech/blind_nbest.jsonl"
EVAL_B500="$KIT_ROOT/eval/b500_b2_tech/blind_nbest.jsonl"
T0_PERM="$KIT_ROOT/eval/t0_probe/perm_map.json"
T0_REP="$KIT_ROOT/eval/t0_probe/t0_report_150.json"

run_preflight() {
  echo "=== [1/3] 校验 P3 训练套件完整性 ==="
  "$PYTHON_BIN" tools/lm_train/pack_train_kit.py verify --kit-dir "$KIT_ROOT"

  echo "=== [2/3] 检测 PyTorch / CUDA 环境 ==="
  "$PYTHON_BIN" -c "import torch, numpy; print('torch=', torch.__version__, 'cuda=', torch.cuda.is_available(), 'dev=', torch.cuda.get_device_name(0) if torch.cuda.is_available() else 'cpu', 'bf16=', torch.cuda.is_bf16_supported() if torch.cuda.is_available() else False)"

  echo "=== [3/3] 运行工具链单元测试 ==="
  "$PYTHON_BIN" -m unittest discover -s tools/lm_train -p "test_*.py"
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

  local dom_dirs=("lccc=$KIT_ROOT/data/lccc" "c4=$KIT_ROOT/data/c4")
  local dom_weights="lccc=0.50,c4=0.50"
  if [[ -d "$KIT_ROOT/data/tech_industry" && -d "$KIT_ROOT/data/office_c4" ]]; then
    dom_dirs+=("tech_industry=$KIT_ROOT/data/tech_industry" "office_c4=$KIT_ROOT/data/office_c4")
    dom_weights="lccc=0.40,c4=0.35,tech_industry=0.18,office_c4=0.07"
  elif [[ -d "$KIT_ROOT/data/tech_industry" ]]; then
    dom_dirs+=("tech_industry=$KIT_ROOT/data/tech_industry")
    dom_weights="lccc=0.42,c4=0.38,tech_industry=0.20"
  fi

  local common_args=(
    --init-ckpt "$INIT_CKPT"
    --disc-pool "$DISC_POOL"
    --domain-dirs "${dom_dirs[@]}"
    --domain-weights "$dom_weights"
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
    P3_D1_debiased_lr2e5)
      "$PYTHON_BIN" tools/lm_train/train_disc.py "${common_args[@]}" \
        --ce-alpha 0.25 --lr 2e-5 --kd-beta 0.0 \
        --cat-weights "homophone_de=1.25,homophone_pronoun=1.15,homophone_zai=1.20,homophone_misc=1.15,tech_dev=1.35,work_office=1.20" \
        --hard-boost 1.25 $EXTRA_ARGS
      ;;
    P3_D2_debiased_lr3e5_tech)
      "$PYTHON_BIN" tools/lm_train/train_disc.py "${common_args[@]}" \
        --ce-alpha 0.25 --lr 3e-5 --kd-beta 0.0 \
        --cat-weights "homophone_de=1.25,homophone_pronoun=1.10,homophone_zai=1.20,homophone_misc=1.15,tech_dev=1.50,work_office=1.30" \
        --hard-boost 1.30 $EXTRA_ARGS
      ;;
    P3_D3_debiased_gentle)
      "$PYTHON_BIN" tools/lm_train/train_disc.py "${common_args[@]}" \
        --ce-alpha 0.30 --lr 1.5e-5 --kd-beta 0.0 \
        --hard-boost 1.15 $EXTRA_ARGS
      ;;
    *)
      echo "未知 P3 实验槽位: $name（可选: check | P3_D1_debiased_lr2e5 | P3_D2_debiased_lr3e5_tech | P3_D3_debiased_gentle | all_p3）" >&2
      exit 1
      ;;
  esac
}

case "$SLOT" in
  check)
    run_preflight
    ;;
  all_p3)
    run_preflight
    for s in P3_D1_debiased_lr2e5 P3_D2_debiased_lr3e5_tech P3_D3_debiased_gentle; do
      run_slot "$s"
    done
    ;;
  *)
    run_preflight
    run_slot "$SLOT"
    ;;
esac
