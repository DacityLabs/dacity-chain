// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import "./DacityBridge.sol";
import "./WrappedETH.sol";

/// @title DacityAMM
/// @notice Permissionless constant-product AMM (native DCTY <-> bridged wETH, 0.30% LP fee)
///         with atomic one-click `swapNativeAndBridgeToETH` conversion directly to Ethereum ETH,
///         protected by reentrancy guards and initial MINIMUM_LIQUIDITY lock.
contract DacityAMM {
    uint256 public constant MINIMUM_LIQUIDITY = 1_000;

    DacityBridge public immutable bridge;
    WrappedETH public immutable weth;

    uint256 public reserveNative;
    uint256 public reserveWeth;
    uint256 public totalShares;
    uint256 private _reentrancyLock = 1;
    mapping(address => uint256) public shares;

    event LiquidityAdded(address indexed provider, uint256 nativeAmt, uint256 wethAmt, uint256 mintedShares);
    event LiquidityRemoved(address indexed provider, uint256 nativeAmt, uint256 wethAmt, uint256 burnedShares);
    event Swapped(address indexed trader, bool nativeToWeth, uint256 amountIn, uint256 amountOut);
    event SwappedAndBridgedToETH(
        address indexed trader,
        address indexed ethRecipient,
        uint256 nativeIn,
        uint256 ethOut,
        bytes32 indexed withdrawalId
    );

    error ZeroInput();
    error InsufficientLiquidity();
    error SlippageExceeded();
    error TransferFailed();
    error Reentrancy();

    modifier nonReentrant() {
        if (_reentrancyLock != 1) revert Reentrancy();
        _reentrancyLock = 2;
        _;
        _reentrancyLock = 1;
    }

    constructor(address _bridge) {
        require(_bridge != address(0), "zero bridge");
        bridge = DacityBridge(_bridge);
        weth = bridge.weth();
    }

    function addLiquidity(uint256 wethAmount) external payable nonReentrant returns (uint256 minted) {
        if (msg.value == 0 || wethAmount == 0) revert ZeroInput();
        require(weth.transferFrom(msg.sender, address(this), wethAmount), "weth transfer failed");

        if (totalShares == 0) {
            uint256 root = _sqrt(msg.value * wethAmount);
            if (root <= MINIMUM_LIQUIDITY) revert InsufficientLiquidity();
            minted = root - MINIMUM_LIQUIDITY;
            // Permanently lock MINIMUM_LIQUIDITY at address(0) to prevent first-depositor inflation attacks
            shares[address(0)] = MINIMUM_LIQUIDITY;
            totalShares = MINIMUM_LIQUIDITY;
        } else {
            uint256 shareA = (msg.value * totalShares) / reserveNative;
            uint256 shareB = (wethAmount * totalShares) / reserveWeth;
            minted = shareA < shareB ? shareA : shareB;
        }
        if (minted == 0) revert InsufficientLiquidity();

        reserveNative += msg.value;
        reserveWeth += wethAmount;
        totalShares += minted;
        shares[msg.sender] += minted;

        emit LiquidityAdded(msg.sender, msg.value, wethAmount, minted);
    }

    function removeLiquidity(uint256 shareAmount)
        external
        nonReentrant
        returns (uint256 nativeOut, uint256 wethOut)
    {
        if (shareAmount == 0 || shares[msg.sender] < shareAmount) revert InsufficientLiquidity();

        nativeOut = (shareAmount * reserveNative) / totalShares;
        wethOut = (shareAmount * reserveWeth) / totalShares;

        shares[msg.sender] -= shareAmount;
        totalShares -= shareAmount;
        reserveNative -= nativeOut;
        reserveWeth -= wethOut;

        require(weth.transfer(msg.sender, wethOut), "weth transfer failed");
        (bool ok, ) = payable(msg.sender).call{value: nativeOut}("");
        if (!ok) revert TransferFailed();

        emit LiquidityRemoved(msg.sender, nativeOut, wethOut, shareAmount);
    }

    function getAmountOut(uint256 amountIn, uint256 reserveIn, uint256 reserveOut) public pure returns (uint256) {
        if (amountIn == 0 || reserveIn == 0 || reserveOut == 0) revert InsufficientLiquidity();
        uint256 amountInWithFee = amountIn * 997;
        return (amountInWithFee * reserveOut) / (reserveIn * 1000 + amountInWithFee);
    }

    /// @notice Swaps native DCTY for bridged wETH on Dacity Chain.
    function swapNativeForWeth(uint256 minWethOut) external payable nonReentrant returns (uint256 wethOut) {
        if (msg.value == 0) revert ZeroInput();
        wethOut = getAmountOut(msg.value, reserveNative, reserveWeth);
        if (wethOut < minWethOut) revert SlippageExceeded();

        reserveNative += msg.value;
        reserveWeth -= wethOut;

        require(weth.transfer(msg.sender, wethOut), "weth transfer failed");
        emit Swapped(msg.sender, true, msg.value, wethOut);
    }

    /// @notice Swaps bridged wETH for native DCTY on Dacity Chain.
    function swapWethForNative(uint256 wethIn, uint256 minNativeOut)
        external
        nonReentrant
        returns (uint256 nativeOut)
    {
        if (wethIn == 0) revert ZeroInput();
        nativeOut = getAmountOut(wethIn, reserveWeth, reserveNative);
        if (nativeOut < minNativeOut) revert SlippageExceeded();

        require(weth.transferFrom(msg.sender, address(this), wethIn), "weth transfer failed");
        reserveWeth += wethIn;
        reserveNative -= nativeOut;

        (bool ok, ) = payable(msg.sender).call{value: nativeOut}("");
        if (!ok) revert TransferFailed();

        emit Swapped(msg.sender, false, wethIn, nativeOut);
    }

    /// @notice Atomic 1-transaction conversion: native DCTY -> wETH -> burn via DacityBridge -> unlock ETH on Ethereum.
    function swapNativeAndBridgeToETH(
        uint256 minEthOut,
        address ethRecipient,
        uint256 dstChainId
    ) external payable nonReentrant returns (bytes32 withdrawalId, uint256 ethOut) {
        if (msg.value == 0) revert ZeroInput();
        ethOut = getAmountOut(msg.value, reserveNative, reserveWeth);
        if (ethOut < minEthOut) revert SlippageExceeded();

        reserveNative += msg.value;
        reserveWeth -= ethOut;

        // Burn AMM's output wETH directly through DacityBridge so the relayer unlocks real ETH on Ethereum
        withdrawalId = bridge.withdrawToEthereum(ethRecipient, ethOut, dstChainId);

        emit Swapped(msg.sender, true, msg.value, ethOut);
        emit SwappedAndBridgedToETH(msg.sender, ethRecipient, msg.value, ethOut, withdrawalId);
    }

    function _sqrt(uint256 y) internal pure returns (uint256 z) {
        if (y > 3) {
            z = y;
            uint256 x = y / 2 + 1;
            while (x < z) {
                z = x;
                x = (y / x + x) / 2;
            }
        } else if (y != 0) {
            z = 1;
        }
    }
}
