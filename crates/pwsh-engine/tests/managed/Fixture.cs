using System;
using System.Collections.Generic;

namespace Example {
    public interface ITransform { int Apply(int input); int MÉTHOD(); }
    public abstract class Transform : ITransform {
        public abstract int Apply(int input);
        public int MÉTHOD() => 23;
        public int Twice(int input) => Apply(Apply(input));
    }
    public sealed class Counter : Transform {
        public int Step { get; set; }
        public Counter(int step) { Step = step; }
        public override int Apply(int input) => input + Step;
        public Counter Self() => this;
        public Counter Next { get; set; }
        public void Link(Counter other) { Next = other; other.Next = this; }
        public static int ThroughInterface(ITransform t, int input) => t.Apply(input);
    }
    public sealed class ArrayWriter {
        private readonly object[] items;
        public ArrayWriter(object[] items) { this.items = items; }
        public int Step {
            get {
                items[0] = new Counter(1);
                return 2;
            }
        }
    }
    public class Box<T> {
        public T Value { get; set; }
        public Box(T item) { Value = item; }
        public U Echo<U>(U value) => value;
    }
    public static class Demo {
        private static int calls = 5;
        public static int Calls => calls;
        private static int Main(string[] args) {
            Console.Write(args[0]);
            Console.WriteLine(args.Length);
            return args.Length + args[0].Length;
        }
        public static int Compute(int count) {
            ITransform add = new Counter(3);
            var items = new List<int>();
            for (int i = 0; i < count; ++i) items.Add(add.Apply(i));
            int sum = 0;
            for (int i = 0; i < items.Count; ++i) sum += items[i];
            return sum;
        }
        public static int Divide(int n) {
            try { return 12 / n; }
            catch (DivideByZeroException) { return -1; }
            finally { ++calls; }
        }
        public static int Throw() => throw new InvalidOperationException("no value");
        public static int Loop() { while (true) { } }
        public static T Identity<T>(T value) => value;
        public static string Title(string value) => value.Trim().ToUpperInvariant();
        public static int Widen(double x) => 1;
        public static int Widen(object x) => 2;
        public static int Pick(int x) => 1;
        public static int Pick(long x) => 2;
        public static int Pick(string x) => 3;
        public static int[] Bump(int[] a, int[] b) { a[0]++; b[0]++; return b; }
        public static int[] Pair(int x) => new int[]{ x, x+1 };
        public static string Nothing() => null;
        public static void Increment() { ++calls; }
        public static int External(int n) => Arithmetic.Double(n);
        public static int Processors() => Environment.ProcessorCount;
        public static long Utc() => DateTime.UtcNow.Ticks;
        public static void Unsupported() { GC.Collect(); }
        public static void Ignore(object[] graph) { }
        public static object[] Covariant() => new string[]{"a"};
        private static object[] graph;
        public static object[] BadExport() {
            graph = new object[3];
            graph[0] = 7;
            graph[1] = new List<int>{42};
            graph[2] = graph;
            return graph;
        }
        public static bool ListIntact() => graph[1] != null;
        public static object[] Recover() { graph[1] = "ok"; return graph; }
        private static IEnumerator<int> savedList;
        private static IEnumerator<int> savedArray;
        public static void SaveEnumerators() {
            savedList = new List<int>{42,43}.GetEnumerator();
            savedArray = ((IEnumerable<int>)new int[]{17,18}).GetEnumerator();
        }
        public static int NextList() => savedList.MoveNext() ? savedList.Current : -1;
        public static int NextArray() => savedArray.MoveNext() ? savedArray.Current : -1;
        public static void ClearEnumerators() { savedList = null; savedArray = null; }
        public static int OnlyValue<T>(T item) where T: struct => 11;
        public static int Comparable<T>() where T: IComparable, IComparable<T> => 41;
        public static int RequiresBase<T, U>() where T: U => 42;
        private static Func<int> saved;
        public static void Capture(int x) { saved = () => ++x; }
        public static int Resume() => saved();
        private static System.IO.MemoryStream stream;
        public static void Stream() { stream = new System.IO.MemoryStream(new byte[]{42,43}); }
        public static int NextByte() => stream.ReadByte();
        public static int OnlyClass<T>(T item) where T: class => 12;
        public static int NeedsNew<T>() where T: new() => 13;
        public static int OnlyTransform<T>(T item) where T: ITransform => item.Apply(5);
        public static int[] Held { get; private set; }
        public static void Save(int[] values) { Held = values; }
        public static int Read() => Held[0];
        public static void Fail(int[] values) {
            values[0]++;
            throw new InvalidOperationException();
        }
        public static int Cycles() {
            var a = new Counter(1);
            a.Link(new Counter(2));
            var list = new List<object>();
            list.Add(list);
            object[] items = new object[1];
            items[0] = items;
            return a.Next.Step + items.Length;
        }
    }
}

namespace Example {
    public interface ISource<out T> { }
    public interface ISink<in T> { }
    public class Port<T> : ISource<T>, ISink<T> { }
    public class Slot<T> {
        static Slot() { ++BindingProbe.Initializers; }
        public static int Stored;
        public static void Set(int n) { Stored = n; }
        public static int Get() => Stored;
    }
    public static class BindingProbe {
        public static int Initializers;
        public static int Runs() => Initializers;
        public static int ReadNested() => Slot<Slot<Slot<int>>>.Get();
        public static int ReadArrays() => Slot<int[][]>.Stored;
        public static int Read<T>() => Slot<T>.Get();
        public static string Full<T>() => typeof(T).FullName;
        public static string ArgumentFull<T>() => typeof(T).GetGenericArguments()[0].FullName;
        public static string ElementText<T>() => typeof(T).GetElementType().ToString();
        public static bool Assign<T,U>() => typeof(T).IsAssignableFrom(typeof(U));
        public static bool Equal<T,U>() => typeof(T) == typeof(U);
        public static bool Instance<T>(object a) => typeof(T).IsInstanceOfType(a);
        public static bool Is<T>(object a) => a is T;
        public static bool Cast<T>(object a) => (T)a != null;
        public static bool CastRef<T>(object a) where T : class => (T)a != null;
        public static bool ArrayInstance<T,U>() => typeof(T).IsInstanceOfType(new U[0]);
        public static bool ArrayIs<T,U>() => new U[0] is T;
        public static bool ArrayCast<T,U>() => (T)(object)new U[0] != null;
    }
}
