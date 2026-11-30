// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import "./WrappedETH.sol";

/// @title DacityBridge
/// @notice Dacity Chain side of the canonical bidirectional ETH bridge.
///         Mints 1:1 wETH on verified Ethereum deposit proofs and burns wETH to unlock ETH on Ethereum.
contract DacityBridge {
    WrappedETH public immutable weth;
    uint256 public immutable threshold;
    uint256 public withdrawalNonce;

    mapping(address => bool) public isValidator;
    mapping(bytes32 => bool) public processedDeposits;

    event MintedFromEthereum(
        bytes32 indexed depositId,
        address indexed recipient,
        uint256 amount,
        uint256 srcChainId
    );

    event WithdrawalInitiated(
        bytes32 indexed withdrawalId,
        address indexed sender,
        address indexed recipient,
        uint256 amount,
        uint256 dstChainId
    );

    error ZeroAmount();
    error InvalidRecipient();
    error AlreadyProcessed();
    error InvalidThreshold();
    error QuorumNotMet();
    error DuplicateOrInvalidValidator();

    constructor(address[] memory validators, uint256 _threshold) {
        if (_threshold == 0 || _threshold > validators.length) revert InvalidThreshold();
        threshold = _threshold;
        for (uint256 i = 0; i < validators.length; i++) {
            require(validators[i] != address(0), "zero validator");
            isValidator[validators[i]] = true;
        }
        weth = new WrappedETH(address(this));
    }

    /// @notice Mints 1:1 wETH on Dacity Chain after verifying >= `threshold` distinct validator signatures.
    function mintFromEthereum(
        bytes32 depositId,
        address recipient,
        uint256 amount,
        uint256 srcChainId,
        bytes[] calldata signatures
    ) external {
        if (processedDeposits[depositId]) revert AlreadyProcessed();
        if (amount == 0) revert ZeroAmount();
        if (recipient == address(0)) revert InvalidRecipient();
        if (signatures.length < threshold) revert QuorumNotMet();

        bytes32 digest = keccak256(
            abi.encodePacked(
                "DACITY_BRIDGE_DEPOSIT_V1",
                depositId,
                recipient,
                amount,
                srcChainId,
                block.chainid
            )
        );
        bytes32 ethSigned = keccak256(abi.encodePacked("\x19Ethereum Signed Message:\n32", digest));

        address[] memory seen = new address[](signatures.length);
        uint256 validCount = 0;

        for (uint256 i = 0; i < signatures.length; i++) {
            address signer = _recover(ethSigned, signatures[i]);
            if (!isValidator[signer]) revert DuplicateOrInvalidValidator();
            for (uint256 j = 0; j < validCount; j++) {
                if (seen[j] == signer) revert DuplicateOrInvalidValidator();
            }
            seen[validCount] = signer;
            validCount++;
        }

        if (validCount < threshold) revert QuorumNotMet();

        processedDeposits[depositId] = true;
        weth.mint(recipient, amount);

        emit MintedFromEthereum(depositId, recipient, amount, srcChainId);
    }

    /// @notice Burns wETH on Dacity Chain and emits a verifiable withdrawal event to unlock ETH on Ethereum.
    function withdrawToEthereum(
        address recipient,
        uint256 amount,
        uint256 dstChainId
    ) external returns (bytes32 withdrawalId) {
        if (amount == 0) revert ZeroAmount();
        if (recipient == address(0)) revert InvalidRecipient();

        weth.burnFrom(msg.sender, amount);

        uint256 nonce = ++withdrawalNonce;
        withdrawalId = keccak256(
            abi.encodePacked(block.chainid, address(this), msg.sender, recipient, amount, dstChainId, nonce)
        );

        emit WithdrawalInitiated(withdrawalId, msg.sender, recipient, amount, dstChainId);
    }

    function _recover(bytes32 ethSignedHash, bytes calldata sig) internal pure returns (address) {
        if (sig.length != 65) return address(0);
        bytes32 r;
        bytes32 s;
        uint8 v;
        assembly {
            r := calldataload(sig.offset)
            s := calldataload(add(sig.offset, 32))
            v := byte(0, calldataload(add(sig.offset, 64)))
        }
        if (v < 27) v += 27;
        if (v != 27 && v != 28) return address(0);
        return ecrecover(ethSignedHash, v, r, s);
    }
}
