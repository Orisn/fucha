"""Generate and verify the exact deny set for the Windows owned Core fixture.

No sockets, changes to the host, or name lookup. Only literal IPs from ActiveStore are
recognized; provider-specific dynamic keywords or an ambiguous address always fail closed.
"""
import argparse
import ipaddress as ip
import json
import sys
import unittest

V4 = tuple(ip.IPv4Network("0.0.0.0/0").address_exclude(ip.IPv4Network("127.0.0.1/32")))
V6 = (ip.IPv6Network("::/1"), ip.IPv6Network("8000::/1"))
EXPECTED = (*V4, *V6)


def rule_tokens():
    # NetSecurity accepts an address and native CIDR bit count. For the two zero-start
    # networks, use a nonzero member to avoid special-casing the unspecified address in
    # parsers. Windows may normalize to a network address or dotted IPv4 netmask on readback.
    return [
        f"{net.network_address if int(net.network_address) else net.network_address + 1}/{net.prefixlen}"
        for net in EXPECTED
    ]


def parse_member(token):
    if not isinstance(token, str) or not token or len(token) > 150 or "%" in token:
        raise ValueError("Not an unscoped literal address.")
    if "-" in token:
        bounds = token.split("-")
        if len(bounds) != 2:
            raise ValueError("Invalid address range.")
        return tuple(ip.summarize_address_range(ip.ip_address(bounds[0]), ip.ip_address(bounds[1])))
    return (ip.ip_network(token, strict=False),)


def unions(networks):
    return tuple(
        tuple(ip.collapse_addresses(net for net in networks if net.version == version))
        for version in (4, 6)
    )


def verify(value):
    if not isinstance(value, list) or not 1 <= len(value) <= 256:
        raise ValueError("ActiveStore did not return one bounded list of literal addresses.")
    actual = tuple(net for token in value for net in parse_member(token))
    if unions(actual) != unions(EXPECTED):
        raise ValueError("ActiveStore is not exactly all IP addresses except 127.0.0.1.")


class ScopeTests(unittest.TestCase):
    def test_exact_subnets_and_loopback(self):
        self.assertEqual(len(V4), 32)
        self.assertEqual(sum(net.num_addresses for net in V4), (1 << 32) - 1)
        self.assertEqual(sum(net.num_addresses for net in V6), 1 << 128)
        for net in V4:
            self.assertNotIn(ip.ip_address("127.0.0.1"), net)
        for literal in ("0.0.0.0", "127.0.0.0", "127.0.0.2", "255.255.255.255"):
            self.assertTrue(any(ip.ip_address(literal) in net for net in V4))
        verify(rule_tokens())

    def test_equivalent_provider_readback(self):
        normalized = [f"{net.network_address}/{net.netmask}" for net in V4]
        verify(["::/0", *reversed(normalized)])
        verify(["0.0.0.0-127.0.0.0", "127.0.0.2-255.255.255.255", "::/0"])

    def test_fail_closed_for_changed_scope(self):
        for data in (
            rule_tokens()[1:],
            rule_tokens()[:-1],
            [*rule_tokens(), "127.0.0.1"],
            [*rule_tokens(), "Any"],
            ["LocalSubnet"],
            "Any",
            [],
        ):
            with self.subTest(data=data):
                with self.assertRaises(ValueError):
                    verify(data)


def main():
    parser = argparse.ArgumentParser()
    mutually_exclusive = parser.add_mutually_exclusive_group(required=True)
    mutually_exclusive.add_argument("--prefixes", action="store_true")
    mutually_exclusive.add_argument("--verify-readback", action="store_true")
    mutually_exclusive.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.prefixes:
        print(json.dumps(rule_tokens()))
    elif args.self_test:
        result = unittest.TextTestRunner().run(unittest.defaultTestLoader.loadTestsFromTestCase(ScopeTests))
        raise SystemExit(0 if result.wasSuccessful() else 1)
    else:
        try:
            text = sys.stdin.read(65537)
            if len(text) > 65536:
                raise ValueError("Address readback too large.")
            verify(json.loads(text))
        except (ValueError, TypeError) as error:
            raise SystemExit(f"Cannot establish the approved firewall scope: {error}") from error
        print("Verified exact independent IP deny set (only 127.0.0.1 excluded).")


if __name__ == "__main__":
    main()
