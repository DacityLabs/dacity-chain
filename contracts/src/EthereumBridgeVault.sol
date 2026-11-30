// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

/// @title EthereumBridgeVault
/// @notice Locks native ETH on Ethereum (or Sepolia) to mint 1:1 wETH on Dacity Chain,
///         and unlocks native ETH upon verifying a threshold validator quorum proof.
contract EthereumBridgeVault {
    /// @dev Upper bound for canonical low-s ECDSA signatures (EIP-2 malleability guard).
    uint256 private constant SECP256K1_HALF_N =
        0x7FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF5D576E7357A4501DDFE92F46681B20A0;

    uint256 public immutable threshold;
    uint256 public depositNonce;
    uint256 public totalLocked;
    uint256 private _reentrancyLock = 1;

    mapping(address => bool) public isValidator;
    mapping(bytes32 => bool) public processedWithdrawals;

    event Locked(
        bytes32 indexed depositId,
        address indexed sender,
        address indexed recipient,
        uint256 amount,
        uint256 dstChainId
    );

    event Unlocked(
        bytes32 indexed withdrawalId,
        address indexed recipient,
        uint256 amount,
        uint256 srcChainId
    );

    error ZeroAmount();
    error InvalidRecipient();
    error AlreadyProcessed();
    error InvalidThreshold();
    error QuorumNotMet();
    error DuplicateOrInvalidValidator();
    error EthTransferFailed();
    error Reentrancy();

    modifier nonReentrant() {
        if (_reentrancyLock != 1) revert Reentrancy();
        _reentrancyLock = 2;
        _;
        _reentrancyLock = 1;
    }

    constructor(address[] memory validators, uint256 _threshold) {
        if (_threshold == 0 || _threshold > validators.length) revert InvalidThreshold();
        threshold = _threshold;
        for (uint256 i = 0; i < validators.length; i++) {
            address v = validators[i];
            if (v == address(0) || isValidator[v]) revert DuplicateOrInvalidValidator();
            isValidator[v] = true;
        }
    }

    /// @notice Locks native ETH into the vault for 1:1 minting on Dacity Chain.
    function lock(address recipient, uint256 dstChainId)
        external
        payable
        nonReentrant
        returns (bytes32 depositId)
    {
        if (msg.value == 0) revert ZeroAmount();
        if (recipient == address(0)) revert InvalidRecipient();

        uint256 nonce = ++depositNonce;
        totalLocked += msg.value;
        depositId = keccak256(
            abi.encodePacked(block.chainid, address(this), msg.sender, recipient, msg.value, dstChainId, nonce)
        );

        emit Locked(depositId, msg.sender, recipient, msg.value, dstChainId);
    }

    /// @notice Unlocks native ETH after verifying >= `threshold` distinct validator signatures.
    function unlock(
        bytes32 withdrawalId,
        address payable recipient,
        uint256 amount,
        uint256 srcChainId,
        bytes[] calldata signatures
    ) external nonReentrant {
        if (processedWithdrawals[withdrawalId]) revert AlreadyProcessed();
        if (amount == 0) revert ZeroAmount();
        if (recipient == address(0)) revert InvalidRecipient();
        if (signatures.length < threshold) revert QuorumNotMet();

        bytes32 digest = keccak256(
            abi.encodePacked(
                "DACITY_BRIDGE_WITHDRAW_V1",
                withdrawalId,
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
            if (signer == address(0) || !isValidator[signer]) revert DuplicateOrInvalidValidator();
            for (uint256 j = 0; j < validCount; j++) {
                if (seen[j] == signer) revert DuplicateOrInvalidValidator();
            }
            seen[validCount] = signer;
            validCount++;
        }

        if (validCount < threshold) revert QuorumNotMet();

        processedWithdrawals[withdrawalId] = true;
        totalLocked -= amount;

        (bool ok, ) = recipient.call{value: amount}("");
        if (!ok) revert EthTransferFailed();

        emit Unlocked(withdrawalId, recipient, amount, srcChainId);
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
        if (uint256(s) > SECP256K1_HALF_N) return address(0);
        if (v < 27) v += 27;
        if (v != 27 && v != 28) return address(0);
        return ecrecover(ethSignedHash, v, r, s);
    }
}
