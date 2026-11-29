#!/usr/bin/env bash
set -euo pipefail

# G2-R 多域字级神经 LM GPU 训练机统一启动脚本
# 用法：
#   bash tools/lm_train/run_g2r_gpu.sh check
#   bash tools/lm_train/run_g2r_gpu.sh E1_open_d192
#   bash tools/lm_train/run_g2r_gpu.sh all

SLOT="${1:-E1_open_d192}"
KIT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$KIT_ROOT"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "$PYTHON_BIN" >/dev/null 2>&1; then
  PYTHON_BIN="python"
fi

BATCH_SIZE="${BATCH_SIZE:-512}"
SEQ_LEN="${SEQ_LEN:-32}"
TOP_N="${TOP_N:-16}"
SEED="${SEED:-42}"
AMP_MODE="${AMP_MODE:-auto}"
EXTRA_ARGS="${EXTRA_ARGS:-}"

VOCAB="$KIT_ROOT/data/vocab.json"
EVAL_OPEN_12="$KIT_ROOT/eval/b2_multi_beam12/blind_nbest.jsonl"
EVAL_OPEN_24="$KIT_ROOT/eval/b2_multi_beam24/blind_nbest.jsonl"
EVAL_WIKI_12="$KIT_ROOT/eval/b2_multi_wiki_beam12/blind_nbest.jsonl"
T0_PERM="$KIT_ROOT/eval/t0_probe/perm_map.json"
T0_REP="$KIT_ROOT/eval/t0_probe/t0_report_150.json"

run_preflight() {
  echo "=== [1/3] 校验套件文件完整性 ==="
  "$PYTHON_BIN" tools/lm_train/pack_train_kit.py verify --kit-dir "$KIT_ROOT"

  echo "=== [2/3] 检测 PyTorch / CUDA 环境 ==="
  "$PYTHON_BIN" -c "import torch, numpy; print('torch=', torch.__version__, 'cuda=', torch.cuda.is_available(), 'dev=', torch.cuda.get_device_name(0) if torch.cuda.is_available() else 'cpu', 'bf16=', torch.cuda.is_bf16_supported() if torch.cuda.is_available() else False)"

  echo "=== [3/3] 运行工具链单元测试 ==="
  "$PYTHON_BIN" -m unittest discover -s tools/lm_train -p "test_*.py"
}

run_slot() {
  local name="$1"
  local out_dir="$KIT_ROOT/runs/$name"
  local eval_extra=()
  if [[ -f "$EVAL_OPEN_24" ]]; then
    eval_extra+=("$EVAL_OPEN_24")
  fi
  local t0_args=()
  if [[ -f "$T0_PERM" && -f "$T0_REP" ]]; then
    t0_args+=(--t0-perm-map "$T0_PERM" --t0-report "$T0_REP")
  fi

  case "$name" in
    E1_open_d192)
      "$PYTHON_BIN" tools/lm_train/train.py \
        --domain-dirs "lccc=$KIT_ROOT/data/lccc" "c4=$KIT_ROOT/data/c4" \
        --domain-weights "lccc=0.50,c4=0.50" \
        --vocab "$VOCAB" --out-dir "$out_dir" \
        --arch tf --d-model 192 --num-layers 2 --n-heads 6 --dropout 0.05 \
        --seq-len "$SEQ_LEN" --batch-size "$BATCH_SIZE" --tokens 200000000 \
        --lr 2.5e-3 --eval-every-tokens 20000000 \
        --eval-nbest "$EVAL_OPEN_12" "${eval_extra[@]}" \
        "${t0_args[@]}" --top-n "$TOP_N" --seed "$SEED" --device auto --amp "$AMP_MODE" $EXTRA_ARGS
      ;;
    E2_open_d256)
      "$PYTHON_BIN" tools/lm_train/train.py \
        --domain-dirs "lccc=$KIT_ROOT/data/lccc" "c4=$KIT_ROOT/data/c4" \
        --domain-weights "lccc=0.50,c4=0.50" \
        --vocab "$VOCAB" --out-dir "$out_dir" \
        --arch tf --d-model 256 --num-layers 2 --n-heads 8 --dropout 0.05 \
        --seq-len "$SEQ_LEN" --batch-size "$BATCH_SIZE" --tokens 250000000 \
        --lr 2.0e-3 --eval-every-tokens 25000000 \
        --eval-nbest "$EVAL_OPEN_12" "${eval_extra[@]}" \
        "${t0_args[@]}" --top-n "$TOP_N" --seed "$SEED" --device auto --amp "$AMP_MODE" $EXTRA_ARGS
      ;;
    E3_open_d192_l4)
      "$PYTHON_BIN" tools/lm_train/train.py \
        --domain-dirs "lccc=$KIT_ROOT/data/lccc" "c4=$KIT_ROOT/data/c4" \
        --domain-weights "lccc=0.50,c4=0.50" \
        --vocab "$VOCAB" --out-dir "$out_dir" \
        --arch tf --d-model 192 --num-layers 4 --n-heads 6 --dropout 0.05 \
        --seq-len "$SEQ_LEN" --batch-size "$BATCH_SIZE" --tokens 250000000 \
        --lr 2.0e-3 --eval-every-tokens 25000000 \
        --eval-nbest "$EVAL_OPEN_12" "${eval_extra[@]}" \
        "${t0_args[@]}" --top-n "$TOP_N" --seed "$SEED" --device auto --amp "$AMP_MODE" $EXTRA_ARGS
      ;;
    E4_all_d192)
      local w_evals=("$EVAL_OPEN_12")
      if [[ -f "$EVAL_WIKI_12" ]]; then
        w_evals=("$EVAL_WIKI_12" "$EVAL_OPEN_12")
      fi
      "$PYTHON_BIN" tools/lm_train/train.py \
        --domain-dirs "lccc=$KIT_ROOT/data/lccc" "c4=$KIT_ROOT/data/c4" "wiki=$KIT_ROOT/data/wiki" \
        --domain-weights "lccc=0.45,c4=0.35,wiki=0.20" \
        --vocab "$VOCAB" --out-dir "$out_dir" \
        --arch tf --d-model 192 --num-layers 2 --n-heads 6 --dropout 0.05 \
        --seq-len "$SEQ_LEN" --batch-size "$BATCH_SIZE" --tokens 200000000 \
        --lr 2.5e-3 --eval-every-tokens 20000000 \
        --eval-nbest "${w_evals[@]}" \
        "${t0_args[@]}" --top-n "$TOP_N" --seed "$SEED" --device auto --amp "$AMP_MODE" $EXTRA_ARGS
      ;;
    *)
      echo "未知实验槽位: $name（可选: check | E1_open_d192 | E2_open_d256 | E3_open_d192_l4 | E4_all_d192 | all）" >&2
      exit 1
      ;;
  esac
}

if [[ "$SLOT" == "check" ]]; then
  run_preflight
  exit 0
fi

run_preflight
if [[ "$SLOT" == "all" ]]; then
  for s in E1_open_d192 E2_open_d256 E3_open_d192_l4 E4_all_d192; do
    run_slot "$s"
  done
else
  run_slot "$SLOT"
fi
