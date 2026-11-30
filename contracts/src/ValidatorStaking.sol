// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

/// @title ValidatorStaking
/// @notice On-chain native DCTY validator registration and stake tracking for Dacity Chain consensus.
contract ValidatorStaking {
    struct Validator {
        address operator;
        string nodeId;
        uint256 stake;
        bool active;
    }

    uint256 public immutable minStake;
    uint256 public totalStaked;
    uint256 private _reentrancyLock = 1;
    address[] public validatorList;
    mapping(address => Validator) public validators;

    event ValidatorRegistered(address indexed operator, string nodeId, uint256 stake);
    event StakeIncreased(address indexed operator, uint256 added, uint256 totalStake);
    event ValidatorExited(address indexed operator, uint256 returnedStake);

    error InsufficientStake();
    error AlreadyRegistered();
    error NotRegistered();
    error TransferFailed();
    error Reentrancy();

    modifier nonReentrant() {
        if (_reentrancyLock != 1) revert Reentrancy();
        _reentrancyLock = 2;
        _;
        _reentrancyLock = 1;
    }

    constructor(uint256 _minStake) {
        minStake = _minStake;
    }

    function registerValidator(string calldata nodeId) external payable nonReentrant {
        if (msg.value < minStake) revert InsufficientStake();
        if (validators[msg.sender].active) revert AlreadyRegistered();

        validators[msg.sender] = Validator({
            operator: msg.sender,
            nodeId: nodeId,
            stake: msg.value,
            active: true
        });
        validatorList.push(msg.sender);
        totalStaked += msg.value;

        emit ValidatorRegistered(msg.sender, nodeId, msg.value);
    }

    function addStake() external payable nonReentrant {
        Validator storage v = validators[msg.sender];
        if (!v.active) revert NotRegistered();
        if (msg.value == 0) revert InsufficientStake();
        v.stake += msg.value;
        totalStaked += msg.value;
        emit StakeIncreased(msg.sender, msg.value, v.stake);
    }

    function exitValidator() external nonReentrant {
        Validator storage v = validators[msg.sender];
        if (!v.active) revert NotRegistered();
        uint256 amount = v.stake;
        v.stake = 0;
        v.active = false;
        totalStaked -= amount;

        (bool ok, ) = payable(msg.sender).call{value: amount}("");
        if (!ok) revert TransferFailed();

        emit ValidatorExited(msg.sender, amount);
    }

    function validatorCount() external view returns (uint256) {
        return validatorList.length;
    }
}
