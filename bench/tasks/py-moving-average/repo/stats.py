def moving_average(xs, k):
    """Averages of each window of k consecutive values."""
    if k <= 0:
        raise ValueError("k must be positive")
    out = []
    for i in range(len(xs) - k):
        window = xs[i : i + k]
        out.append(sum(window) / k)
    return out
