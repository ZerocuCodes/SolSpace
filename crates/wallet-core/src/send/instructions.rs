//! Hand-built instructions for sending (no SPL interface crates: their
//! `Pubkey` / `Instruction` types do not match the ones used here).

use solana_compute_budget_interface::ComputeBudgetInstruction;
use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;

pub const SYSTEM_PROGRAM: Pubkey = Pubkey::from_str_const("11111111111111111111111111111111");
pub const ASSOCIATED_TOKEN_PROGRAM: Pubkey =
    Pubkey::from_str_const("ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL");
pub const COMPUTE_BUDGET_PROGRAM: Pubkey =
    Pubkey::from_str_const("ComputeBudget111111111111111111111111111111");

/// Token / Token-2022 `TransferChecked` discriminator.
const TRANSFER_CHECKED: u8 = 12;
/// Token / Token-2022 `GetAccountDataSize` discriminator.
const GET_ACCOUNT_DATA_SIZE: u8 = 21;
/// Token-2022 `ExtensionType::ImmutableOwner` (u16). The ATA program always
/// adds it when creating a Token-2022 account.
const EXTENSION_IMMUTABLE_OWNER: u16 = 7;
/// Associated Token Account program `CreateIdempotent` discriminator.
const ATA_CREATE_IDEMPOTENT: u8 = 1;

/// The associated token account of `owner` for `mint` under `token_program`.
pub fn associated_token_address(owner: &Pubkey, mint: &Pubkey, token_program: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(
        &[owner.as_ref(), token_program.as_ref(), mint.as_ref()],
        &ASSOCIATED_TOKEN_PROGRAM,
    )
    .0
}

/// `CreateIdempotent`: creates `owner`'s ATA for `mint`, paid by `payer`;
/// succeeds without effect if it already exists.
pub fn create_ata_idempotent(
    payer: &Pubkey,
    owner: &Pubkey,
    mint: &Pubkey,
    token_program: &Pubkey,
) -> Instruction {
    let ata = associated_token_address(owner, mint, token_program);
    Instruction {
        program_id: ASSOCIATED_TOKEN_PROGRAM,
        accounts: vec![
            AccountMeta::new(*payer, true),
            AccountMeta::new(ata, false),
            AccountMeta::new_readonly(*owner, false),
            AccountMeta::new_readonly(*mint, false),
            AccountMeta::new_readonly(SYSTEM_PROGRAM, false),
            AccountMeta::new_readonly(*token_program, false),
        ],
        data: vec![ATA_CREATE_IDEMPOTENT],
    }
}

/// `TransferChecked` (same encoding for classic Token and Token-2022).
pub fn transfer_checked(
    token_program: &Pubkey,
    source: &Pubkey,
    mint: &Pubkey,
    destination: &Pubkey,
    owner: &Pubkey,
    amount: u64,
    decimals: u8,
) -> Instruction {
    let mut data = Vec::with_capacity(10);
    data.push(TRANSFER_CHECKED);
    data.extend_from_slice(&amount.to_le_bytes());
    data.push(decimals);
    Instruction {
        program_id: *token_program,
        accounts: vec![
            AccountMeta::new(*source, false),
            AccountMeta::new_readonly(*mint, false),
            AccountMeta::new(*destination, false),
            AccountMeta::new_readonly(*owner, true),
        ],
        data,
    }
}

/// `GetAccountDataSize` with `[ImmutableOwner]`: exactly the query the ATA
/// program makes before creating a Token-2022 account. The size comes back
/// as u64 LE return data.
pub fn get_ata_data_size(token_program: &Pubkey, mint: &Pubkey) -> Instruction {
    let mut data = vec![GET_ACCOUNT_DATA_SIZE];
    data.extend_from_slice(&EXTENSION_IMMUTABLE_OWNER.to_le_bytes());
    Instruction {
        program_id: *token_program,
        accounts: vec![AccountMeta::new_readonly(*mint, false)],
        data,
    }
}

/// Native SOL transfer.
pub fn sol_transfer(from: &Pubkey, to: &Pubkey, lamports: u64) -> Instruction {
    solana_system_interface::instruction::transfer(from, to, lamports)
}

/// `SetComputeUnitLimit` + `SetComputeUnitPrice` (micro-lamports per CU).
pub fn compute_budget(limit: u32, micro_lamports: u64) -> [Instruction; 2] {
    [
        ComputeBudgetInstruction::set_compute_unit_limit(limit),
        ComputeBudgetInstruction::set_compute_unit_price(micro_lamports),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::TokenProgram;

    fn pk(s: &str) -> Pubkey {
        s.parse().unwrap()
    }

    const USDC: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const PYUSD: &str = "2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo";

    #[test]
    fn ata_matches_real_classic_account() {
        // tests/fixtures/usdc_in_ata_only.json: token account 2Urju9… is
        // owned by C9kMf9… for USDC (classic Token program).
        let ata = associated_token_address(
            &pk("C9kMf9mkLvEkgi24UoecgxfgdRbMrb3rqBTfbBrXAp31"),
            &pk(USDC),
            &TokenProgram::Classic.program_id(),
        );
        assert_eq!(
            ata.to_string(),
            "2Urju9PsB63wXkd6CKV2xVomqeCESzzHjV8cyvHQGBHV"
        );
    }

    #[test]
    fn ata_matches_real_token2022_account() {
        // tests/fixtures/pyusd_out_create_ata.json: the ATA program created
        // DasoUbs… for wallet BRVnk… and the PYUSD mint (Token-2022).
        let ata = associated_token_address(
            &pk("BRVnkLCFqiPgxpePag8hHgFfBkZg7hJoPH4Gr7Pn2hi7"),
            &pk(PYUSD),
            &TokenProgram::Token2022.program_id(),
        );
        assert_eq!(
            ata.to_string(),
            "DasoUbszhxEjxzLFs1mBA4rUTBVfL6mqSZ6dc8J5mZht"
        );
    }

    #[test]
    fn create_idempotent_layout() {
        let (payer, owner, mint) = (Pubkey::new_unique(), Pubkey::new_unique(), pk(USDC));
        let prog = TokenProgram::Classic.program_id();
        let ix = create_ata_idempotent(&payer, &owner, &mint, &prog);
        assert_eq!(ix.program_id, ASSOCIATED_TOKEN_PROGRAM);
        assert_eq!(ix.data, vec![1]);
        let ata = associated_token_address(&owner, &mint, &prog);
        let metas: Vec<_> = ix
            .accounts
            .iter()
            .map(|m| (m.pubkey, m.is_signer, m.is_writable))
            .collect();
        assert_eq!(
            metas,
            vec![
                (payer, true, true),
                (ata, false, true),
                (owner, false, false),
                (mint, false, false),
                (SYSTEM_PROGRAM, false, false),
                (prog, false, false),
            ]
        );
    }

    #[test]
    fn transfer_checked_layout() {
        let (src, dst, owner, mint) = (
            Pubkey::new_unique(),
            Pubkey::new_unique(),
            Pubkey::new_unique(),
            pk(PYUSD),
        );
        let prog = TokenProgram::Token2022.program_id();
        let ix = transfer_checked(&prog, &src, &mint, &dst, &owner, 1_500_000, 6);
        assert_eq!(ix.program_id, prog);
        assert_eq!(ix.data, vec![12, 0x60, 0xe3, 0x16, 0, 0, 0, 0, 0, 6]);
        let metas: Vec<_> = ix
            .accounts
            .iter()
            .map(|m| (m.pubkey, m.is_signer, m.is_writable))
            .collect();
        assert_eq!(
            metas,
            vec![
                (src, false, true),
                (mint, false, false),
                (dst, false, true),
                (owner, true, false),
            ]
        );
    }

    #[test]
    fn get_ata_data_size_layout() {
        let mint = pk(PYUSD);
        let prog = TokenProgram::Token2022.program_id();
        let ix = get_ata_data_size(&prog, &mint);
        assert_eq!(ix.program_id, prog);
        assert_eq!(ix.data, vec![21, 7, 0]);
        assert_eq!(ix.accounts.len(), 1);
        assert_eq!(ix.accounts[0].pubkey, mint);
        assert!(!ix.accounts[0].is_signer && !ix.accounts[0].is_writable);
    }

    #[test]
    fn compute_budget_and_system_bytes() {
        let [limit, price] = compute_budget(1_000, 2_500);
        assert_eq!(limit.program_id, COMPUTE_BUDGET_PROGRAM);
        assert_eq!(limit.data, vec![2, 0xe8, 0x03, 0, 0]);
        assert_eq!(price.program_id, COMPUTE_BUDGET_PROGRAM);
        assert_eq!(price.data, vec![3, 0xc4, 0x09, 0, 0, 0, 0, 0, 0]);
        assert!(limit.accounts.is_empty() && price.accounts.is_empty());

        let (a, b) = (Pubkey::new_unique(), Pubkey::new_unique());
        let ix = sol_transfer(&a, &b, 10_000_000);
        assert_eq!(ix.program_id, SYSTEM_PROGRAM);
        assert_eq!(ix.data, vec![2, 0, 0, 0, 0x80, 0x96, 0x98, 0, 0, 0, 0, 0]);
        assert!(ix.accounts[0].is_signer && ix.accounts[0].is_writable);
        assert!(!ix.accounts[1].is_signer && ix.accounts[1].is_writable);
    }
}
