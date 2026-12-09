import { describe, expect, it } from "vitest";
import { render } from "@testing-library/react";
import { TOKEN_MINTS, TokenIcon } from "./TokenIcon";

const PYUSD_MAINNET = "2b1kV6DkPAnxd5ixfnxCpjxmKwqjjaYmCZfHsFu24GXo";
const PYUSD_DEVNET = "CXk2AMBfi3TwaEL2468s6zP8xq9NxTXjp9gjMgzeUynM";
const USDC_MAINNET = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const USDC_DEVNET = "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU";
const USDT_MAINNET = "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB";

function imgOf(el: HTMLElement) {
  return el.querySelector("img");
}

describe("TokenIcon", () => {
  it("renders_an_emblem_for_each_registry_mint", () => {
    const cases: [string, "mainnet" | "devnet", string, RegExp][] = [
      [PYUSD_MAINNET, "mainnet", "PYUSD", /pyusd/],
      [PYUSD_DEVNET, "devnet", "PYUSD", /pyusd/],
      [USDC_MAINNET, "mainnet", "USDC", /usdc/],
      [USDC_DEVNET, "devnet", "USDC", /usdc/],
      [USDT_MAINNET, "mainnet", "USDT", /usdt/],
      ["SOL", "mainnet", "SOL", /sol/],
      ["SOL", "devnet", "SOL", /sol/],
    ];
    for (const [mint, network, symbol, file] of cases) {
      const { container, unmount } = render(
        <TokenIcon asset={mint} symbol={symbol} network={network} />,
      );
      const img = imgOf(container);
      expect(img, `${symbol} on ${network}`).not.toBeNull();
      expect(img).toHaveAttribute("alt", "");
      expect(img).toHaveAttribute("aria-hidden", "true");
      expect(img!.getAttribute("src")).toMatch(file);
      unmount();
    }
    // The mint map holds exactly the registry's mints (SOL is matched by id).
    expect(Object.keys(TOKEN_MINTS.mainnet).sort()).toEqual(
      [PYUSD_MAINNET, USDC_MAINNET, USDT_MAINNET].sort(),
    );
    expect(Object.keys(TOKEN_MINTS.devnet).sort()).toEqual([PYUSD_DEVNET, USDC_DEVNET].sort());
  });

  it("renders_sol_by_asset_id_without_a_network", () => {
    const { container } = render(<TokenIcon asset="SOL" symbol="SOL" />);
    expect(imgOf(container)!.getAttribute("src")).toMatch(/sol/);
  });

  it("renders_nothing_for_unknown_tokens", () => {
    for (const props of [
      // Wrapped SOL is a mint, not native SOL; a mint claiming "SOL" is not SOL.
      { asset: "So11111111111111111111111111111111111111112", symbol: "WSOL", network: "mainnet" as const },
      { asset: "FakeMint1111111111111111111111111111111111", symbol: "SOL", network: "mainnet" as const },
      { asset: "UnknownMint111111111111111111111111111111", symbol: "BONK" },
    ]) {
      const { container, unmount } = render(<TokenIcon {...props} />);
      expect(container).toBeEmptyDOMElement();
      unmount();
    }
  });

  it("matches_the_mint_of_the_given_network_only", () => {
    // The devnet mint on mainnet is not PYUSD, whatever its symbol says.
    const { container } = render(<TokenIcon asset={PYUSD_DEVNET} symbol="PYUSD" network="mainnet" />);
    expect(container).toBeEmptyDOMElement();
  });

  it("falls_back_to_the_symbol_without_an_asset_id", () => {
    for (const symbol of ["PYUSD", "USDC", "USDT", "SOL"]) {
      const { container, unmount } = render(<TokenIcon symbol={symbol} />);
      expect(imgOf(container), symbol).not.toBeNull();
      unmount();
    }
    const other = render(<TokenIcon symbol="UNVERIFIED:PYUSD" />);
    expect(other.container).toBeEmptyDOMElement();
  });
});
