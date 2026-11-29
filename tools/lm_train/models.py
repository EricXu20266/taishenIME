"""字级自回归神经语言模型定义（CharGRU / 因果 CharTransformer，Weight Tying + 精确全字表输出）。"""

from __future__ import annotations

import math
from typing import Any

import torch
import torch.nn as nn
import torch.nn.functional as F

from vocab import PAD_ID


class CharGRU(nn.Module):
    """基于多层 GRU 与词表权重共享的字级语言模型。"""

    def __init__(
        self,
        vocab_size: int,
        d_model: int = 128,
        num_layers: int = 1,
        dropout: float = 0.05,
        **_: Any,
    ) -> None:
        super().__init__()
        self.vocab_size = int(vocab_size)
        self.d_model = int(d_model)
        self.num_layers = int(num_layers)
        self.dropout_p = float(dropout)

        self.emb = nn.Embedding(self.vocab_size, self.d_model)
        self.drop = nn.Dropout(self.dropout_p)
        self.gru = nn.GRU(
            self.d_model,
            self.d_model,
            num_layers=self.num_layers,
            batch_first=True,
            dropout=self.dropout_p if self.num_layers > 1 else 0.0,
        )
        self.ln = nn.LayerNorm(self.d_model)
        self.out_bias = nn.Parameter(torch.zeros(self.vocab_size))

        self.reset_parameters()

    def reset_parameters(self) -> None:
        nn.init.normal_(self.emb.weight, mean=0.0, std=0.02)
        with torch.no_grad():
            self.emb.weight[PAD_ID].zero_()
        nn.init.zeros_(self.out_bias)

    def forward_hidden(
        self,
        x: torch.Tensor,
        h0: torch.Tensor | None = None,
    ) -> tuple[torch.Tensor, torch.Tensor]:
        emb = self.drop(self.emb(x))
        out, hn = self.gru(emb, h0)
        h_norm = self.ln(self.drop(out))
        return h_norm, hn

    def forward(
        self,
        x: torch.Tensor,
        h0: torch.Tensor | None = None,
    ) -> tuple[torch.Tensor, torch.Tensor]:
        h_norm, hn = self.forward_hidden(x, h0)
        logits = F.linear(h_norm, self.emb.weight, self.out_bias)
        return logits, hn

    def step_hidden(
        self,
        tok_ids: torch.Tensor,
        h_prev: torch.Tensor | None = None,
    ) -> tuple[torch.Tensor, torch.Tensor]:
        """单步增量推进：`tok_ids [B]`, `h_prev [L, B, D]` -> `(h_norm [B, D], h_next [L, B, D])`。"""
        emb = self.drop(self.emb(tok_ids)).unsqueeze(1)
        out, h_next = self.gru(emb, h_prev)
        h_norm = self.ln(self.drop(out.squeeze(1)))
        return h_norm, h_next

    def project_log_probs(self, h_norm: torch.Tensor) -> torch.Tensor:
        logits = F.linear(h_norm, self.emb.weight, self.out_bias)
        return F.log_softmax(logits, dim=-1)


class CausalSelfAttention(nn.Module):
    """显式因果多头自注意力（Pre-LN 模块内部使用）。"""

    def __init__(
        self,
        d_model: int,
        n_heads: int,
        max_len: int,
        dropout: float = 0.05,
    ) -> None:
        super().__init__()
        if d_model % n_heads != 0:
            raise ValueError(f"d_model={d_model} 必须能被 n_heads={n_heads} 整除")
        self.d_model = d_model
        self.n_heads = n_heads
        self.max_len = int(max_len)
        self.head_dim = d_model // n_heads
        self.scale = 1.0 / math.sqrt(self.head_dim)

        self.qkv = nn.Linear(d_model, 3 * d_model, bias=True)
        self.proj = nn.Linear(d_model, d_model, bias=True)
        self.attn_drop = nn.Dropout(dropout)
        self.resid_drop = nn.Dropout(dropout)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        bsz, seqlen, d_model = x.shape
        if seqlen > self.max_len:
            raise ValueError(f"输入长度 seq_len={seqlen} 超过 max_len={self.max_len}")
        qkv = self.qkv(x)
        q, k, v = qkv.split(d_model, dim=-1)
        q = q.view(bsz, seqlen, self.n_heads, self.head_dim).transpose(1, 2)
        k = k.view(bsz, seqlen, self.n_heads, self.head_dim).transpose(1, 2)
        v = v.view(bsz, seqlen, self.n_heads, self.head_dim).transpose(1, 2)

        drop_p = self.attn_drop.p if self.training else 0.0
        y = F.scaled_dot_product_attention(q, k, v, dropout_p=drop_p, is_causal=True)
        y = y.transpose(1, 2).contiguous().view(bsz, seqlen, d_model)
        return self.resid_drop(self.proj(y))


class TransformerBlock(nn.Module):
    """Pre-LN 因果 Transformer 残差块。"""

    def __init__(
        self,
        d_model: int,
        n_heads: int,
        max_len: int,
        dropout: float = 0.05,
    ) -> None:
        super().__init__()
        self.ln1 = nn.LayerNorm(d_model)
        self.attn = CausalSelfAttention(d_model, n_heads, max_len, dropout)
        self.ln2 = nn.LayerNorm(d_model)
        self.fc_in = nn.Linear(d_model, 4 * d_model, bias=True)
        self.fc_out = nn.Linear(4 * d_model, d_model, bias=True)
        self.mlp_drop = nn.Dropout(dropout)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        x = x + self.attn(self.ln1(x))
        h = F.gelu(self.fc_in(self.ln2(x)))
        h = self.mlp_drop(self.fc_out(h))
        return x + h


class CharTransformer(nn.Module):
    """基于 Pre-LN 因果自注意力与权重共享的字级语言模型。"""

    def __init__(
        self,
        vocab_size: int,
        d_model: int = 128,
        num_layers: int = 2,
        n_heads: int = 4,
        max_len: int = 64,
        dropout: float = 0.05,
        **_: Any,
    ) -> None:
        super().__init__()
        self.vocab_size = int(vocab_size)
        self.d_model = int(d_model)
        self.num_layers = int(num_layers)
        self.n_heads = int(n_heads)
        self.max_len = int(max_len)
        self.dropout_p = float(dropout)

        self.emb = nn.Embedding(self.vocab_size, self.d_model)
        self.pos_emb = nn.Embedding(self.max_len, self.d_model)
        self.drop = nn.Dropout(self.dropout_p)
        self.blocks = nn.ModuleList(
            [TransformerBlock(self.d_model, self.n_heads, self.max_len, self.dropout_p) for _ in range(self.num_layers)]
        )
        self.ln_f = nn.LayerNorm(self.d_model)
        self.out_bias = nn.Parameter(torch.zeros(self.vocab_size))

        self.reset_parameters()

    def reset_parameters(self) -> None:
        nn.init.normal_(self.emb.weight, mean=0.0, std=0.02)
        with torch.no_grad():
            self.emb.weight[PAD_ID].zero_()
        nn.init.normal_(self.pos_emb.weight, mean=0.0, std=0.02)
        nn.init.zeros_(self.out_bias)
        proj_std = 0.02 / math.sqrt(2 * self.num_layers)
        for blk in self.blocks:
            nn.init.normal_(blk.attn.qkv.weight, mean=0.0, std=0.02)
            nn.init.zeros_(blk.attn.qkv.bias)
            nn.init.normal_(blk.attn.proj.weight, mean=0.0, std=proj_std)
            nn.init.zeros_(blk.attn.proj.bias)
            nn.init.normal_(blk.fc_in.weight, mean=0.0, std=0.02)
            nn.init.zeros_(blk.fc_in.bias)
            nn.init.normal_(blk.fc_out.weight, mean=0.0, std=proj_std)
            nn.init.zeros_(blk.fc_out.bias)

    def forward_hidden(self, x: torch.Tensor) -> torch.Tensor:
        seqlen = x.size(1)
        if seqlen > self.max_len:
            raise ValueError(f"输入长度 seq_len={seqlen} 超过 max_len={self.max_len}")
        pos = torch.arange(seqlen, device=x.device, dtype=torch.long)
        h = self.drop(self.emb(x) + self.pos_emb(pos).unsqueeze(0))
        for blk in self.blocks:
            h = blk(h)
        return self.ln_f(h)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        h_norm = self.forward_hidden(x)
        return F.linear(h_norm, self.emb.weight, self.out_bias)

    def project_log_probs(self, h_norm: torch.Tensor) -> torch.Tensor:
        logits = F.linear(h_norm, self.emb.weight, self.out_bias)
        return F.log_softmax(logits, dim=-1)


def build_model(config: dict[str, Any]) -> nn.Module:
    arch = str(config["arch"]).lower()
    if arch == "gru":
        return CharGRU(**config)
    if arch in {"transformer", "tf"}:
        return CharTransformer(**config)
    raise ValueError(f"未知模型架构: {arch!r}")


def count_parameters(model: nn.Module) -> int:
    return sum(p.numel() for p in model.parameters())
